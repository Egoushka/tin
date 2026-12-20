//! Outbound device agent: the phone or Mac connects to the hub (never the other way), lists its policy-allowed tools
//! and serves calls the hub forwards. Writes still need a valid hub lease covering the tool; the device's own policy
//! decides allow, refuse or approval, so the hub cannot widen it.

use crate::mcp::Server;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

const MAX_FRAME: usize = 1 << 20;
pub const RECONNECT: Duration = Duration::from_secs(2);

fn send(writer: &mut impl Write, msg: &Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_FRAME {
        return Err("agent frame too large".into());
    }
    bytes.push(b'\n');
    writer.write_all(&bytes).and_then(|_| writer.flush()).map_err(|e| format!("write hub: {e}"))
}

fn read_frame(reader: &mut impl BufRead) -> Result<Option<String>, String> {
    let mut line = String::new();
    let mut limited = (&mut *reader).take((MAX_FRAME + 1) as u64);
    let n = limited.read_line(&mut line).map_err(|e| format!("read hub: {e}"))?;
    if n == 0 {
        return Ok(None);
    }
    if n > MAX_FRAME || !line.ends_with('\n') {
        return Err("hub frame too large".into());
    }
    Ok(Some(line))
}

/// One hub connection: sends `hello`, then answers `list` and `call` requests until the hub closes it.
pub fn serve_connection(server: Arc<Server>, device: &str, hub_addr: &str, token: &str) -> Result<(), String> {
    let stream = TcpStream::connect(hub_addr).map_err(|e| format!("connect {hub_addr}: {e}"))?;
    stream.set_nodelay(true).ok();
    stream.set_write_timeout(Some(Duration::from_secs(30))).ok();
    let mut writer = stream.try_clone().map_err(|e| e.to_string())?;
    send(&mut writer, &json!({ "type": "hello", "device": device, "token": token }))?;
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
            "call" => {
                let name = msg.get("tool").and_then(Value::as_str).unwrap_or("");
                let args = msg.get("args").cloned().unwrap_or(json!({}));
                let result = server.agent_call(name, &args, msg.get("lease"));
                json!({ "id": id, "result": result })
            }
            other => json!({ "id": id, "error": format!("unknown hub method: {other}") }),
        };
        send(&mut writer, &reply)?;
    }
    Ok(())
}

/// Reconnects forever with a short pause, for `tin agent`.
pub fn serve_forever(server: Arc<Server>, device: String, hub_addr: String, token: String) -> ! {
    loop {
        if let Err(e) = serve_connection(server.clone(), &device, &hub_addr, &token) {
            eprintln!("tin agent: {e}");
        }
        std::thread::sleep(RECONNECT);
    }
}
