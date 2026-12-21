//! Device hub: one MCP endpoint for connected phone and Mac agents. Agents dial out to the hub; the hub namespaces
//! their tools (`mac__clipboard_get`, `phone__tap`), applies its policy, routes calls, and manages scoped control
//! leases granted by one approvals tap. Devices enforce their own policy too, so the hub cannot widen it.

use crate::gate::{Gate, Outcome};
use crate::mcp::{self, annotations};
use crate::policy::{Decision, Policy, Subject};
use crate::redact::redact;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_FRAME: usize = 1 << 20;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy)]
enum ListenerRole {
    Both,
    AgentOnly,
    McpOnly,
}
pub const LEASE_TOOL: &str = "lease__request";
pub const REVOKE_TOOL: &str = "lease__revoke";
pub const LEASE_DEFAULT_SECS: u64 = 600;
pub const LEASE_MAX_SECS: u64 = 3600;
const LEASE_MAX_VERBS: usize = 20;

/// The public MCP name of one local device tool: `system__clipboard_get` on `mac` becomes `mac__clipboard_get`.
pub fn public_name(device: &str, local_name: &str) -> String {
    let base = local_name.strip_prefix("system__").unwrap_or(local_name);
    format!("{device}__{base}")
}

/// The id the hub policy names: the verb name for system verbs, the local tool name for app functions.
fn policy_id(local_name: &str) -> &str {
    local_name.strip_prefix("system__").unwrap_or(local_name)
}

#[derive(Debug, Clone)]
struct RemoteTool {
    device: String,
    public_name: String,
    local_name: String,
    local_id: String,
    description: String,
    title: String,
    schema: Value,
    read_only: bool,
}

fn parse_catalog(device: &str, listing: &Value) -> Result<Vec<RemoteTool>, String> {
    let arr = listing.get("tools").and_then(Value::as_array).ok_or("device tool listing has no tools array")?;
    let mut out = Vec::new();
    for t in arr {
        let Some(local_name) = t.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else { continue };
        if local_name.len() > 128 || local_name.chars().any(|c| c.is_control()) {
            continue;
        }
        let read_only = t.get("read_only").and_then(Value::as_bool).unwrap_or(false);
        let description = t.get("description").and_then(Value::as_str).unwrap_or("").to_string();
        let schema = t.get("inputSchema").cloned().unwrap_or(json!({ "type": "object", "properties": {} }));
        let public_name = public_name(device, local_name);
        out.push(RemoteTool {
            device: device.to_string(),
            public_name: public_name.clone(),
            local_name: local_name.to_string(),
            local_id: policy_id(local_name).to_string(),
            description,
            title: format!("{local_name} ({device})"),
            schema,
            read_only,
        });
    }
    out.sort_by(|a, b| a.public_name.cmp(&b.public_name));
    Ok(out)
}

#[derive(Clone)]
struct Lease {
    id: String,
    device: String,
    public_names: Vec<String>,
    local_names: Vec<String>,
    expires: Instant,
    expires_at: u64,
}

enum Pending {
    Call {
        device: String,
        local_name: String,
        args: Value,
    },
    Lease {
        device: String,
        public_names: Vec<String>,
        local_names: Vec<String>,
        secs: u64,
    },
}

type Reply = Result<Value, String>;

struct DeviceConn {
    name: String,
    link: u64,
    writer: Mutex<TcpStream>,
    pending: Mutex<HashMap<u64, Sender<Reply>>>,
    next: AtomicU64,
    closed: AtomicBool,
    catalog: RwLock<Vec<RemoteTool>>,
}

impl DeviceConn {
    fn request(&self, method: &str, extra: Value) -> Reply {
        if self.closed.load(Ordering::SeqCst) {
            return Err("device disconnected".into());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let mut obj = Map::new();
        obj.insert("id".into(), json!(id));
        obj.insert("method".into(), json!(method));
        if let Some(m) = extra.as_object() {
            for (k, v) in m {
                obj.insert(k.clone(), v.clone());
            }
        }
        let mut bytes = match serde_json::to_vec(&Value::Object(obj)) {
            Ok(b) => b,
            Err(e) => return Err(e.to_string()),
        };
        if bytes.len() > MAX_FRAME {
            self.pending.lock().unwrap().remove(&id);
            return Err("request too large".into());
        }
        bytes.push(b'\n');
        let write = {
            let mut w = self.writer.lock().unwrap();
            w.write_all(&bytes).and_then(|_| w.flush()).map_err(|e| format!("write device: {e}"))
        };
        if let Err(e) = write {
            self.pending.lock().unwrap().remove(&id);
            return Err(e);
        }
        // A held Presence prompt can wait up to 300 s; everything else gets the short device timeout.
        let timeout = if method == "call" && extra.get("tool").and_then(Value::as_str) == Some("presence__wait") {
            let secs = extra.pointer("/args/seconds").and_then(Value::as_u64).unwrap_or(30).min(300);
            Duration::from_secs(secs + 5)
        } else {
            REQUEST_TIMEOUT
        };
        match rx.recv_timeout(timeout) {
            Ok(reply) => reply,
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!("device {} did not answer {method} in time", self.name))
            }
        }
    }

    fn fulfill(&self, msg: Value) {
        let Some(id) = msg.get("id").and_then(Value::as_u64) else { return };
        let Some(tx) = self.pending.lock().unwrap().remove(&id) else { return };
        let reply = match msg.get("error") {
            Some(Value::String(e)) => Err(e.clone()),
            Some(_) => Err("device error".into()),
            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = tx.send(reply);
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let waiting: Vec<Sender<Reply>> = self.pending.lock().unwrap().drain().map(|(_, tx)| tx).collect();
        for tx in waiting {
            let _ = tx.send(Err("device disconnected".into()));
        }
    }
}

pub struct Hub {
    token: String,
    mcp_token: Option<String>,
    policy: Policy,
    gate: Option<Arc<Gate>>,
    devices: RwLock<HashMap<String, Arc<DeviceConn>>>,
    leases: Mutex<Vec<Lease>>,
    pending: Mutex<HashMap<String, Pending>>,
    next_link: AtomicU64,
    next_lease: AtomicU64,
}

impl Hub {
    pub fn new(policy: Policy, token: impl Into<String>, gate: Option<Arc<Gate>>) -> Self {
        Self {
            token: token.into(),
            mcp_token: None,
            policy,
            gate,
            devices: RwLock::new(HashMap::new()),
            leases: Mutex::new(Vec::new()),
            pending: Mutex::new(HashMap::new()),
            next_link: AtomicU64::new(1),
            next_lease: AtomicU64::new(1),
        }
    }

    /// Requires `Authorization: Bearer <token>` on MCP HTTP requests when set. Device agents still authenticate with
    /// their own hello token; this keeps direct tailnet callers from bypassing the gateway's client keys.
    pub fn with_mcp_token(mut self, token: Option<String>) -> Self {
        self.mcp_token = token.filter(|t| !t.is_empty());
        self
    }

    /// Whether an MCP HTTP `Authorization` header may call `/mcp`. No configured token means open (local/dev).
    pub fn mcp_authorized(&self, authorization: Option<&str>) -> bool {
        let Some(expected) = self.mcp_token.as_deref() else { return true };
        let Some(given) = authorization.and_then(|h| h.strip_prefix("Bearer ")) else { return false };
        let (a, b) = (given.trim().as_bytes(), expected.as_bytes());
        if a.len() != b.len() {
            return false;
        }
        a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }

    pub fn gate(&self) -> Option<Arc<Gate>> {
        self.gate.clone()
    }

    /// Accepts outbound agent connections on `addr`, returning the bound address. When both roles share one
    /// listener, HTTP MCP is served there too; pass a separate address to [`Hub::listen_mcp`] to keep MCP off it.
    pub fn listen(self: &Arc<Self>, addr: &str) -> Result<SocketAddr, String> {
        self.serve(addr, ListenerRole::Both)
    }

    /// Accepts only outbound agent `hello` handshakes on `addr`; other traffic is closed unread.
    pub fn listen_agents(self: &Arc<Self>, addr: &str) -> Result<SocketAddr, String> {
        self.serve(addr, ListenerRole::AgentOnly)
    }

    /// Serves only MCP HTTP (`/mcp` and `/health`) on `addr`.
    pub fn listen_mcp(self: &Arc<Self>, addr: &str) -> Result<SocketAddr, String> {
        self.serve(addr, ListenerRole::McpOnly)
    }

    fn serve(self: &Arc<Self>, addr: &str, role: ListenerRole) -> Result<SocketAddr, String> {
        let listener = TcpListener::bind(addr).map_err(|e| format!("bind {addr}: {e}"))?;
        let local = listener.local_addr().map_err(|e| e.to_string())?;
        let hub = self.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let hub = hub.clone();
                        std::thread::spawn(move || hub.handle_stream(stream, role));
                    }
                    Err(e) => eprintln!("tin hub: accept: {e}"),
                }
            }
        });
        Ok(local)
    }

    fn handle_stream(self: Arc<Self>, stream: TcpStream, role: ListenerRole) {
        stream.set_nodelay(true).ok();
        stream.set_write_timeout(Some(Duration::from_secs(10))).ok();
        let Ok(read) = stream.try_clone() else { return };
        let mut reader = BufReader::new(read);
        // Agents open with a JSON `hello` object; MCP clients send HTTP. On a shared listener sniff the first byte
        // without consuming it; a dedicated listener accepts only its own role.
        let first = match role {
            ListenerRole::McpOnly => None,
            _ => match reader.fill_buf() {
                Ok(buf) => buf.iter().copied().find(|b| !b.is_ascii_whitespace()),
                Err(_) => return,
            },
        };
        match (role, first) {
            (ListenerRole::AgentOnly | ListenerRole::Both, Some(b'{')) => self.handle_agent_stream(stream, reader),
            (ListenerRole::McpOnly, _) | (ListenerRole::Both, Some(_)) => self.serve_mcp_stream(reader, stream),
            _ => {}
        }
    }

    fn serve_mcp_stream(self: Arc<Self>, reader: BufReader<TcpStream>, stream: TcpStream) {
        stream.set_read_timeout(Some(Duration::from_secs(60))).ok();
        if let Err(e) = crate::transport::serve_hub_connection(&self, reader, stream)
            && !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
        {
            eprintln!("tin hub: connection: {e}");
        }
    }

    fn handle_agent_stream(self: Arc<Self>, writer: TcpStream, mut reader: BufReader<TcpStream>) {
        let line = match read_frame(&mut reader) {
            Ok(Some(l)) => l,
            _ => return,
        };
        let hello: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => return,
        };
        let reply_err = |mut writer: TcpStream, message: &str| {
            let _ = send_frame(&mut writer, &json!({ "type": "error", "message": message }));
        };
        if hello.get("type").and_then(Value::as_str) != Some("hello") {
            reply_err(writer, "hello is required");
            return;
        }
        let device = hello.get("device").and_then(Value::as_str).unwrap_or("").to_string();
        if !valid_device(&device) {
            reply_err(writer, "device must be 1-32 lowercase letters, digits or dashes");
            return;
        }
        let token = hello.get("token").and_then(Value::as_str).unwrap_or("");
        if !constant_eq(token.as_bytes(), self.token.as_bytes()) {
            eprintln!("tin hub: refused {device}: bad token");
            reply_err(writer, "bad token");
            return;
        }
        if let Some(revoked) = hello.get("revoked").and_then(Value::as_array) {
            let ids: Vec<String> = revoked.iter().filter_map(Value::as_str).map(str::to_string).collect();
            if !ids.is_empty() {
                self.drop_leases(&device, &ids);
            }
        }
        let link = self.next_link.fetch_add(1, Ordering::Relaxed);
        let conn = Arc::new(DeviceConn {
            name: device.clone(),
            link,
            writer: Mutex::new(writer),
            pending: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            catalog: RwLock::new(Vec::new()),
        });
        let reader_conn = conn.clone();
        let reader_hub = self.clone();
        let reader_device = device.clone();
        let reader = std::thread::spawn(move || {
            let mut reader = reader;
            while let Ok(Some(line)) = read_frame(&mut reader) {
                if let Ok(msg) = serde_json::from_str::<Value>(&line) {
                    if msg.get("type").and_then(Value::as_str) == Some("lease_stop") {
                        let ids: Vec<String> = msg
                            .get("leases")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                            .unwrap_or_default();
                        reader_hub.drop_leases(&reader_device, &ids);
                    } else {
                        reader_conn.fulfill(msg);
                    }
                }
            }
            reader_conn.close();
            reader_hub.unregister(&reader_device, link);
        });
        match conn.request("list", json!({})) {
            Ok(listing) => match parse_catalog(&device, &listing) {
                Ok(catalog) => {
                    *conn.catalog.write().unwrap() = catalog.clone();
                    self.devices.write().unwrap().insert(device.clone(), conn.clone());
                    eprintln!("tin hub: {device} connected ({} tools)", catalog.len());
                }
                Err(e) => eprintln!("tin hub: {device} listing: {e}"),
            },
            Err(e) => eprintln!("tin hub: {device} list failed: {e}"),
        }
        let _ = reader.join();
    }

    fn unregister(&self, device: &str, link: u64) {
        let mut devices = self.devices.write().unwrap();
        if devices.get(device).is_some_and(|c| c.link == link) {
            devices.remove(device);
            eprintln!("tin hub: {device} disconnected");
        }
    }

    fn device(&self, name: &str) -> Option<Arc<DeviceConn>> {
        self.devices.read().unwrap().get(name).cloned()
    }

    fn device_tools(&self) -> Vec<RemoteTool> {
        let devices: Vec<Arc<DeviceConn>> = self.devices.read().unwrap().values().cloned().collect();
        let mut out = Vec::new();
        for d in devices {
            out.extend(d.catalog.read().unwrap().iter().cloned());
        }
        out.sort_by(|a, b| a.public_name.cmp(&b.public_name));
        out
    }

    fn find_tool(&self, public_name: &str) -> Option<RemoteTool> {
        self.device_tools().into_iter().find(|t| t.public_name == public_name)
    }

    fn decision(&self, tool: &RemoteTool) -> Decision {
        self.policy.decide_subject(&Subject { package: &tool.device, id: &tool.local_id, read_only: Some(tool.read_only) })
    }

    pub fn handle(&self, msg: &Value) -> Option<Value> {
        let id = msg.get("id").cloned()?;
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": mcp::PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "tin-hub", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "Device hub for tin: phone tools are named phone__* and Mac tools mac__*. Reads run at once; writes wait for one approvals tap or for a short control lease granted by lease__request."
            })),
            "ping" => Ok(json!({})),
            "tools/list" => self.list_tools().map(|tools| json!({ "tools": tools })).map_err(|e| (-32603, e)),
            "tools/call" => Ok(self.call_tool(&params)),
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        Some(match result {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        })
    }

    fn list_tools(&self) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        for t in self.device_tools() {
            let decision = self.decision(&t);
            if decision == Decision::Deny {
                continue;
            }
            let note = match decision {
                Decision::Approval => "[waits for a tap in the approvals app, or a lease] ",
                Decision::Refuse => "[moves money: never runs, approval or not] ",
                _ => "",
            };
            let read_only = decision == Decision::Allow;
            out.push(json!({
                "name": t.public_name,
                "title": t.title,
                "description": format!("{note}{}", t.description),
                "inputSchema": t.schema,
                "annotations": annotations(&t.title, read_only, true),
            }));
        }
        if self.gate.is_some() {
            out.push(json!({
                "name": LEASE_TOOL,
                "title": "Ask for a control lease",
                "description": "Ask the owner once for a short lease to run listed write tools on one device. Once granted, calls to those tools run without another tap until it expires or is revoked. Returns a lease id and expiry, or a pending ticket for approval__wait.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "connected device name, e.g. mac or phone" },
                        "verbs": { "type": "array", "minItems": 1, "maxItems": LEASE_MAX_VERBS, "items": { "type": "string" }, "description": "write tool names, e.g. [\"mac__clipboard_set\"]" },
                        "seconds": { "type": "integer", "minimum": 1, "maximum": LEASE_MAX_SECS, "description": "seconds until it expires (default 600)" }
                    },
                    "required": ["device", "verbs"]
                },
                "annotations": annotations("Ask for a control lease", false, false),
            }));
            out.push(json!({
                "name": REVOKE_TOOL,
                "title": "Revoke a control lease",
                "description": "Stop one active control lease now, before its expiry.",
                "inputSchema": { "type": "object", "properties": { "lease": { "type": "string" } }, "required": ["lease"] },
                "annotations": annotations("Revoke a control lease", false, false),
            }));
            out.push(json!({
                "name": mcp::WAIT_TOOL,
                "title": "Wait for an approval",
                "description": "Keeps waiting for the owner's decision on a held call or lease request, and returns its result once approved.",
                "inputSchema": { "type": "object", "properties": { "ticket": { "type": "string" } }, "required": ["ticket"] },
                "annotations": annotations("Wait for an approval", false, false),
            }));
        }
        out.sort_by(|a, b| a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")));
        Ok(out)
    }

    fn call_tool(&self, params: &Value) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        match name {
            mcp::WAIT_TOOL => self.wait_for_ticket(args.get("ticket").and_then(Value::as_str)),
            LEASE_TOOL => self.lease_request(&args),
            REVOKE_TOOL => self.lease_revoke(&args),
            _ => self.call_device(name, &args),
        }
    }

    fn call_device(&self, name: &str, args: &Value) -> Value {
        let Some(tool) = self.find_tool(name) else {
            return tool_error(&format!("unknown or not allowed tool: {name}"));
        };
        match self.decision(&tool) {
            Decision::Allow => self.forward_policy_allowed(&tool, args),
            Decision::Refuse => tool_error(&format!(
                "refused: {} moves money, and tin never runs such functions, approval or not. Open the app yourself instead.",
                tool.local_id
            )),
            Decision::Deny => tool_error(&format!("unknown or not allowed tool: {name}")),
            Decision::Approval => {
                if let Some(lease) = self.active_lease(&tool.device, &tool.public_name) {
                    let auth = lease_auth(&lease);
                    return self.forward(&tool.device, &tool.local_name, args, Some(auth));
                }
                let Some(gate) = &self.gate else {
                    return tool_error(&format!(
                        "approval required: {name} changes state, and this hub has no approvals gate running, so it does not run it."
                    ));
                };
                let title = format!("tin: {name}");
                let summary = format!("arguments: {}", clip(&args.to_string(), 300));
                match gate.hold(name, args, &title, &summary) {
                    Ok(held) => {
                        self.pending.lock().unwrap().insert(
                            held.ticket.clone(),
                            Pending::Call { device: tool.device.clone(), local_name: tool.local_name.clone(), args: args.clone() },
                        );
                        self.wait_for_ticket(Some(&held.ticket))
                    }
                    Err(e) => tool_error(&format!("could not ask for approval: {e}")),
                }
            }
        }
    }

    fn lease_request(&self, args: &Value) -> Value {
        let Some(gate) = &self.gate else { return tool_error("this hub has no approvals gate, so leases cannot be granted") };
        let Some(device) = args.get("device").and_then(Value::as_str) else { return tool_error("device: a string is required") };
        if !valid_device(device) {
            return tool_error("device: 1-32 lowercase letters, digits or dashes");
        }
        if self.device(device).is_none() {
            return tool_error(&format!("device {device} is not connected"));
        }
        let Some(verbs) = args.get("verbs").and_then(Value::as_array) else { return tool_error("verbs: an array of tool names is required") };
        if verbs.is_empty() || verbs.len() > LEASE_MAX_VERBS {
            return tool_error(&format!("verbs: 1 to {LEASE_MAX_VERBS} tool names are required"));
        }
        let secs = args.get("seconds").and_then(Value::as_u64).unwrap_or(LEASE_DEFAULT_SECS);
        if !(1..=LEASE_MAX_SECS).contains(&secs) {
            return tool_error(&format!("seconds: 1 to {LEASE_MAX_SECS} is required"));
        }
        let tools = self.device_tools();
        let mut public_names = Vec::new();
        let mut local_names = Vec::new();
        for v in verbs {
            let Some(name) = v.as_str() else { return tool_error("verbs: every entry must be a string") };
            if public_names.iter().any(|p| p == name) {
                return tool_error(&format!("verbs: {name} is listed twice"));
            }
            let Some(tool) = tools.iter().find(|t| t.public_name == name) else {
                return tool_error(&format!("verbs: {name} is not a tool on {device}"));
            };
            if tool.device != device {
                return tool_error(&format!("verbs: {name} is not on {device}"));
            }
            match self.decision(tool) {
                Decision::Approval => {}
                Decision::Refuse => return tool_error(&format!("verbs: {name} moves money and can never be leased")),
                Decision::Allow => return tool_error(&format!("verbs: {name} is read-only and needs no lease")),
                Decision::Deny => return tool_error(&format!("verbs: {name} is not allowed by this hub's policy")),
            }
            public_names.push(name.to_string());
            local_names.push(tool.local_name.clone());
        }
        let title = format!("tin: allow {device} to run {}", public_names.join(", "));
        let summary = format!("control lease for {secs} s; stop from the device or with lease__revoke");
        match gate.hold(LEASE_TOOL, args, &title, &summary) {
            Ok(held) => {
                self.pending.lock().unwrap().insert(
                    held.ticket.clone(),
                    Pending::Lease { device: device.to_string(), public_names, local_names, secs },
                );
                self.wait_for_ticket(Some(&held.ticket))
            }
            Err(e) => tool_error(&format!("could not ask for approval: {e}")),
        }
    }

    fn drop_leases(&self, device: &str, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let stopped: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut leases = self.leases.lock().unwrap();
        let before = leases.len();
        leases.retain(|l| !(l.device == device && stopped.contains(l.id.as_str())));
        if leases.len() != before {
            eprintln!("tin hub: {device} stopped {} lease(s)", before - leases.len());
        }
    }

    fn announce_lease(&self, device: &str, lease: &Lease) -> Result<(), String> {
        let Some(conn) = self.device(device) else { return Err(format!("device {device} is not connected")) };
        conn.request(
            "lease",
            json!({
                "lease": lease.id,
                "expires_at": lease.expires_at,
                "verbs": &lease.local_names,
            }),
        )
        .map(|_| ())
    }

    fn lease_revoke(&self, args: &Value) -> Value {
        let Some(id) = args.get("lease").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            return tool_error("lease: a lease id is required");
        };
        let (device, remaining) = {
            let mut leases = self.leases.lock().unwrap();
            let now = Instant::now();
            leases.retain(|l| l.expires > now);
            let device = leases.iter().find(|l| l.id == id).map(|l| l.device.clone());
            leases.retain(|l| l.id != id);
            (device, leases.len())
        };
        if let Some(device) = &device
            && let Some(conn) = self.device(device)
        {
            let _ = conn.request("lease_revoke", json!({ "lease": id }));
        }
        let removed = device.is_some();
        json_result(json!({ "ok": removed, "lease": id, "remaining": remaining }))
    }

    fn wait_for_ticket(&self, ticket: Option<&str>) -> Value {
        let Some(ticket) = ticket.filter(|s| !s.is_empty()) else { return tool_error("ticket: a string is required") };
        let Some(gate) = &self.gate else { return tool_error("this hub has no approvals gate, so nothing is ever held") };
        let outcome = gate.wait(ticket);
        match outcome {
            Outcome::Run { .. } => {
                let action = self.pending.lock().unwrap().remove(ticket);
                let result = match action {
                    Some(Pending::Call { device, local_name, args }) => {
                        let auth = json!({
                            "id": format!("{ticket}/call"),
                            "expires_at": now_unix() + 300,
                            "verbs": [local_name],
                        });
                        self.forward(&device, &local_name, &args, Some(auth))
                    }
                    Some(Pending::Lease { device, public_names, local_names, secs }) => {
                        let lease = self.grant_lease(device.clone(), public_names, local_names, secs);
                        match self.announce_lease(&device, &lease) {
                            Ok(()) => json_result(json!({
                                "status": "granted",
                                "lease": lease.id,
                                "device": lease.device,
                                "verbs": lease.public_names,
                                "expires_in_secs": secs,
                            })),
                            Err(e) => {
                                self.drop_leases(&device, std::slice::from_ref(&lease.id));
                                tool_error(&format!("could not arm the control lease on {device}: {e}"))
                            }
                        }
                    }
                    None => tool_error(&format!("{ticket} has no pending action")),
                };
                gate.finish(ticket, result.clone());
                result
            }
            Outcome::Pending => json!({
                "content": [{ "type": "text", "text": format!("Waiting for a tap in the approvals app. Call {} with ticket {ticket} to keep waiting.", mcp::WAIT_TOOL) }],
                "structuredContent": { "status": "pending", "ticket": ticket },
                "isError": false,
            }),
            Outcome::Done(result) => result,
            Outcome::Denied(action) => {
                self.pending.lock().unwrap().remove(ticket);
                tool_error(&format!("denied in the approvals app ({action}); not run"))
            }
            Outcome::Expired => {
                self.pending.lock().unwrap().remove(ticket);
                tool_error(&format!("{ticket} expired without a decision; not run"))
            }
            Outcome::Running => tool_error(&format!("{ticket} was approved and is running for another caller")),
            Outcome::Unknown => tool_error(&format!("no such ticket: {ticket}")),
        }
    }

    fn forward_policy_allowed(&self, tool: &RemoteTool, args: &Value) -> Value {
        self.forward(&tool.device, &tool.local_name, args, None)
    }

    fn forward(&self, device: &str, local_name: &str, args: &Value, lease: Option<Value>) -> Value {
        let Some(conn) = self.device(device) else { return tool_error(&format!("device {device} is not connected")) };
        let mut extra = json!({ "tool": local_name, "args": args });
        if let Some(l) = lease {
            extra["lease"] = l;
        }
        match conn.request("call", extra) {
            Ok(v) if v.is_object() => v,
            Ok(_) => tool_error(&format!("device {device} returned an invalid tool result")),
            Err(e) => tool_error(&format!("device {device}: {e}")),
        }
    }

    fn active_lease(&self, device: &str, public_name: &str) -> Option<Lease> {
        let mut leases = self.leases.lock().unwrap();
        let now = Instant::now();
        leases.retain(|l| l.expires > now);
        leases.iter().find(|l| l.device == device && l.public_names.iter().any(|p| p == public_name)).cloned()
    }

    fn grant_lease(&self, device: String, public_names: Vec<String>, local_names: Vec<String>, secs: u64) -> Lease {
        let n = self.next_lease.fetch_add(1, Ordering::Relaxed);
        let lease = Lease {
            id: format!("lease-{}-{n}", unix_ms()),
            device,
            public_names,
            local_names,
            expires: Instant::now() + Duration::from_secs(secs),
            expires_at: now_unix() + secs,
        };
        self.leases.lock().unwrap().push(lease.clone());
        lease
    }
}

fn lease_auth(lease: &Lease) -> Value {
    json!({
        "id": lease.id,
        "expires_at": lease.expires_at,
        "verbs": lease.local_names,
    })
}

fn valid_device(name: &str) -> bool {
    !name.is_empty() && name.len() <= 32 && !name.contains("__") && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

fn send_frame(writer: &mut impl Write, msg: &Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    writer.write_all(&bytes).and_then(|_| writer.flush()).map_err(|e| e.to_string())
}

fn read_frame(reader: &mut impl BufRead) -> Result<Option<String>, String> {
    let mut line = String::new();
    let mut limited = (&mut *reader).take((MAX_FRAME + 1) as u64);
    let n = limited.read_line(&mut line).map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(None);
    }
    if n > MAX_FRAME || !line.ends_with('\n') {
        return Err("frame too large".into());
    }
    Ok(Some(line))
}

fn tool_error(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": redact(text) }], "isError": true })
}

fn json_result(v: Value) -> Value {
    json!({ "content": [{ "type": "text", "text": v.to_string() }], "structuredContent": v, "isError": false })
}

fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn unix_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}
