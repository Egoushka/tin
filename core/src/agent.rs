//! Outbound device agent: the phone or Mac connects to the hub (never the other way), lists its policy-allowed tools
//! and serves calls the hub forwards. Writes still need a valid hub lease covering the tool; the device's own policy
//! decides allow, refuse or approval, so the hub cannot widen it. The owner can stop active leases locally over the
//! agent's control socket; the device remembers the stopped lease ids and tells the hub to drop them.

use crate::mcp::Server;
use crate::transport;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_FRAME: usize = 1 << 20;
pub const RECONNECT: Duration = Duration::from_secs(2);
pub const CONTROL_SOCKET: &str = "tin-agent";

fn send(writer: &mut impl Write, msg: &Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_FRAME {
        return Err("agent frame too large".into());
    }
    bytes.push(b'\n');
    writer
        .write_all(&bytes)
        .and_then(|_| writer.flush())
        .map_err(|e| format!("write hub: {e}"))
}

fn read_frame(reader: &mut impl BufRead) -> Result<Option<String>, String> {
    let mut line = String::new();
    let mut limited = (&mut *reader).take((MAX_FRAME + 1) as u64);
    let n = limited
        .read_line(&mut line)
        .map_err(|e| format!("read hub: {e}"))?;
    if n == 0 {
        return Ok(None);
    }
    if n > MAX_FRAME || !line.ends_with('\n') {
        return Err("hub frame too large".into());
    }
    Ok(Some(line))
}

#[derive(Default)]
struct Leases {
    active: HashMap<String, u64>,
    revoked: HashSet<String>,
}

/// State shared by one agent process across hub reconnects and its local control socket.
#[derive(Clone, Default)]
pub struct AgentState {
    leases: Arc<Mutex<Leases>>,
    writer: Arc<Mutex<Option<TcpStream>>>,
}

impl AgentState {
    pub fn new() -> Self {
        Self::default()
    }

    /// The hub tells the device when it grants a lease, so a local stop can name and revoke it before any call.
    pub fn track_lease(&self, lease: &Value) -> bool {
        let Some(id) = lease
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        let expires = lease.get("expires_at").and_then(Value::as_u64).unwrap_or(0);
        if expires < now_unix() {
            return false;
        }
        let mut leases = self.leases.lock().unwrap();
        if leases.revoked.contains(id) {
            return false;
        }
        leases.active.insert(id.to_string(), expires);
        true
    }

    pub fn forget_lease(&self, id: &str) {
        self.leases.lock().unwrap().active.remove(id);
    }

    pub fn is_revoked(&self, id: &str) -> bool {
        self.leases.lock().unwrap().revoked.contains(id)
    }

    pub fn revoked(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .leases
            .lock()
            .unwrap()
            .revoked
            .iter()
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    /// Stops every lease this device knows about now: remembers them as revoked and tells the hub if connected.
    pub fn stop_all(&self) -> Vec<String> {
        let ids: Vec<String> = {
            let mut leases = self.leases.lock().unwrap();
            let now = now_unix();
            leases.active.retain(|_, expires| *expires >= now);
            let mut ids: Vec<String> = leases.active.keys().cloned().collect();
            ids.sort();
            for id in &ids {
                leases.revoked.insert(id.clone());
            }
            leases.active.clear();
            ids
        };
        if !ids.is_empty() {
            let msg = json!({ "type": "lease_stop", "leases": ids });
            if let Err(e) = self.send(&msg) {
                eprintln!("tin agent: could not tell the hub about the local stop: {e}");
            }
        }
        ids
    }

    fn attach(&self, stream: TcpStream) {
        *self.writer.lock().unwrap() = Some(stream);
    }

    fn detach(&self) {
        *self.writer.lock().unwrap() = None;
    }

    fn send(&self, msg: &Value) -> Result<(), String> {
        let mut writer = self.writer.lock().unwrap();
        let Some(stream) = writer.as_mut() else {
            return Err("not connected to a hub".into());
        };
        send(stream, msg).map_err(|e| e.replacen("write hub", "write agent", 1))
    }
}

fn error_result(text: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": crate::redact::redact(text) }],
        "isError": true,
    })
}

/// One hub connection: sends `hello`, then answers `list`, `lease`, `lease_revoke` and `call` requests until the
/// hub closes it.
pub fn serve_connection(
    server: Arc<Server>,
    device: &str,
    hub_addr: &str,
    token: &str,
) -> Result<(), String> {
    serve_connection_with(server, device, hub_addr, token, &AgentState::new())
}

pub fn serve_connection_with(
    server: Arc<Server>,
    device: &str,
    hub_addr: &str,
    token: &str,
    state: &AgentState,
) -> Result<(), String> {
    let stream = TcpStream::connect(hub_addr).map_err(|e| format!("connect {hub_addr}: {e}"))?;
    stream.set_nodelay(true).ok();
    stream.set_write_timeout(Some(Duration::from_secs(30))).ok();
    let writer = stream.try_clone().map_err(|e| e.to_string())?;
    state.attach(writer);
    let result = (|| -> Result<(), String> {
        state.send(&json!({
            "type": "hello",
            "device": device,
            "token": token,
            "revoked": state.revoked(),
        }))?;
        let mut reader = BufReader::new(stream);
        while let Some(line) = read_frame(&mut reader)? {
            if line.trim().is_empty() {
                continue;
            }
            let msg: Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                Err(e) => return Err(format!("hub sent invalid JSON: {e}")),
            };
            let id = msg.get("id").cloned().unwrap_or(Value::Null);
            let reply = match msg.get("method").and_then(Value::as_str).unwrap_or("") {
                "list" => match server.agent_tools() {
                    Ok(tools) => json!({ "id": id, "result": { "tools": tools } }),
                    Err(e) => json!({ "id": id, "error": e }),
                },
                "lease" => {
                    let lease = json!({
                        "id": msg.get("lease").cloned().unwrap_or(Value::Null),
                        "expires_at": msg.get("expires_at").cloned().unwrap_or(Value::Null),
                        "verbs": msg.get("verbs").cloned().unwrap_or(json!([])),
                    });
                    let ok = state.track_lease(&lease);
                    json!({ "id": id, "result": { "ok": ok } })
                }
                "lease_revoke" => {
                    if let Some(lease) = msg.get("lease").and_then(Value::as_str) {
                        state.forget_lease(lease);
                    }
                    json!({ "id": id, "result": { "ok": true } })
                }
                "call" => {
                    let name = msg.get("tool").and_then(Value::as_str).unwrap_or("");
                    let args = msg.get("args").cloned().unwrap_or(json!({}));
                    let lease = msg.get("lease").filter(|l| !l.is_null());
                    let result = match lease {
                        Some(l)
                            if l.get("id")
                                .and_then(Value::as_str)
                                .is_some_and(|id| state.is_revoked(id)) =>
                        {
                            error_result("lease stopped on this device; ask for a new lease")
                        }
                        other => server.agent_call(name, &args, other),
                    };
                    json!({ "id": id, "result": result })
                }
                other => json!({ "id": id, "error": format!("unknown hub method: {other}") }),
            };
            state.send(&reply)?;
        }
        Ok(())
    })();
    state.detach();
    result
}

/// Reconnects forever with a short pause, for `tin agent`.
pub fn serve_forever(
    server: Arc<Server>,
    device: String,
    hub_addr: String,
    token: String,
    control_socket: Option<String>,
) -> ! {
    let state = AgentState::new();
    if let Some(name) = control_socket.filter(|s| !s.is_empty()) {
        match transport::bind(&name) {
            Ok(listener) => {
                let state = state.clone();
                std::thread::spawn(move || serve_control(state, listener));
            }
            Err(e) => eprintln!("tin agent: control socket @{name}: {e}"),
        }
    }
    loop {
        if let Err(e) = serve_connection_with(server.clone(), &device, &hub_addr, &token, &state) {
            eprintln!("tin agent: {e}");
        }
        std::thread::sleep(RECONNECT);
    }
}

/// Serves the local stop socket. Only root, the shell user and the process owner (or the test user) may connect.
pub fn serve_control(state: AgentState, listener: UnixListener) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let state = state.clone();
                std::thread::spawn(move || handle_control(state, stream));
            }
            Err(e) => eprintln!("tin agent: control accept: {e}"),
        }
    }
}

fn handle_control(state: AgentState, mut stream: UnixStream) {
    match transport::peer_uid(&stream) {
        Ok(uid) if transport::allowed_uids().contains(&uid) => {}
        Ok(uid) => {
            eprintln!("tin agent: refused control from uid {uid}");
            return;
        }
        Err(e) => {
            eprintln!("tin agent: control peer uid: {e}");
            return;
        }
    }
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
    let mut line = String::new();
    let Ok(mut reader) = stream.try_clone().map_err(|e| e.to_string()) else {
        return;
    };
    if BufReader::new(&mut reader).read_line(&mut line).is_err() {
        return;
    }
    let reply = match line.trim() {
        "stop" => format!("ok {}\n", state.stop_all().len()),
        other => format!(
            "error unknown command: {}\n",
            other.chars().take(40).collect::<String>()
        ),
    };
    let _ = stream
        .write_all(reply.as_bytes())
        .and_then(|()| stream.flush());
}

/// The `tin stop` command: asks the local agent to stop all active control leases.
pub fn stop_control(socket: &str) -> Result<usize, String> {
    let mut stream = transport::connect(socket).map_err(|e| format!("connect @{socket}: {e}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
    stream
        .write_all(b"stop\n")
        .and_then(|()| stream.flush())
        .map_err(|e| format!("write @{socket}: {e}"))?;
    let mut line = String::new();
    BufReader::new(stream)
        .read_line(&mut line)
        .map_err(|e| format!("read @{socket}: {e}"))?;
    let reply = line.trim();
    let count = reply
        .strip_prefix("ok ")
        .and_then(|n| n.trim().parse::<usize>().ok())
        .ok_or_else(|| {
            if reply.is_empty() {
                "agent did not answer".to_string()
            } else {
                format!("agent answered: {reply}")
            }
        })?;
    Ok(count)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
