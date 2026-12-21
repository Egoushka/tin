//! M1 device hub and outbound agent checks: fake Mac/phone agents connect over TCP, the hub namespaces tools, holds
//! writes for approvals or a control lease, and the device's own policy still refuses what the hub cannot widen.

mod common;

use common::{Inbox, KEY};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tin_core::backend::Backend;
use tin_core::gate::{Gate, GateConfig};
use tin_core::hub::Hub;
use tin_core::mcp::Server;
use tin_core::policy::Policy;
use tin_core::system::Verb;

const TOKEN: &str = "hub-test-secret";

/// Device policy: clipboard read allowed, clipboard write needs approval (so a live hub lease is required).
const DEVICE_POLICY: &str = r#"
[[allow]]
package = "system"
function = "clipboard_get"

[[allow]]
package = "system"
function = "clipboard_set"
"#;

/// Hub policy: both tools listed for mac and phone; the write stays Approval because the verb is read_only = false.
const HUB_POLICY: &str = r#"
[[allow]]
package = "mac"
function = "clipboard_get"

[[allow]]
package = "mac"
function = "clipboard_set"

[[allow]]
package = "phone"
function = "clipboard_get"

[[allow]]
package = "phone"
function = "clipboard_set"
"#;

#[derive(Clone, Default)]
struct FakeDevice {
    calls: Arc<Mutex<Vec<Vec<String>>>>,
}

impl FakeDevice {
    fn ran(&self, program: &str) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().iter().filter(|c| c[0] == program).cloned().collect()
    }
}

impl Backend for FakeDevice {
    fn execute(&self, _: &str, _: &str, _: &str) -> Result<String, String> {
        Err("fake device has no app functions".into())
    }
    fn shell(&self, program: &str, args: &[String]) -> Result<String, String> {
        let mut call = vec![program.to_string()];
        call.extend(args.iter().cloned());
        self.calls.lock().unwrap().push(call);
        Ok(match program {
            "pbpaste" => "https://waymark.lab.hrabovskyi.online\n".into(),
            _ => String::new(),
        })
    }
    fn verbs(&self) -> &'static [Verb] {
        tin_core::macos::VERBS
    }
    fn instructions(&self) -> &'static str {
        tin_core::macos::INSTRUCTIONS
    }
}

/// Hub policy for the phone: battery read and tap write on the phone namespace.
const PHONE_HUB_POLICY: &str = r#"
[[allow]]
package = "phone"
function = "battery"

[[allow]]
package = "phone"
function = "tap"
"#;

const PHONE_DEVICE_POLICY: &str = r#"
[[allow]]
package = "system"
function = "battery"

[[allow]]
package = "system"
function = "tap"
"#;

#[derive(Clone, Default)]
struct FakePhone {
    calls: Arc<Mutex<Vec<Vec<String>>>>,
}

impl FakePhone {
    fn ran(&self, program: &str) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().iter().filter(|c| c[0] == program).cloned().collect()
    }
}

impl Backend for FakePhone {
    fn execute(&self, _: &str, _: &str, _: &str) -> Result<String, String> {
        Err("fake phone has no app functions".into())
    }
    fn shell(&self, program: &str, args: &[String]) -> Result<String, String> {
        let mut call = vec![program.to_string()];
        call.extend(args.iter().cloned());
        self.calls.lock().unwrap().push(call);
        Ok(match (program, args.first().map(String::as_str)) {
            ("dumpsys", Some("battery")) => "  level: 80\n  scale: 100\n  status: 3\n  plugged: 2\n".into(),
            _ => String::new(),
        })
    }
    fn verbs(&self) -> &'static [Verb] {
        tin_core::system::VERBS
    }
    fn instructions(&self) -> &'static str {
        tin_core::system::INSTRUCTIONS
    }
}

fn spawn_phone_agent(
    device: &str,
    addr: SocketAddr,
    token: &str,
    policy: &str,
    state: Option<tin_core::agent::AgentState>,
) -> FakePhone {
    let backend = FakePhone::default();
    let calls = backend.clone();
    let server = Arc::new(Server::new(Box::new(backend), Policy::from_toml(policy).unwrap()));
    let (device, addr, token) = (device.to_string(), addr.to_string(), token.to_string());
    let state = state.unwrap_or_default();
    std::thread::spawn(move || {
        let _ = tin_core::agent::serve_connection_with(server, &device, &addr, &token, &state);
    });
    calls
}

fn hub(policy: &str) -> (Arc<Hub>, Inbox, Arc<Gate>) {
    let inbox = Inbox::default();
    let cfg = GateConfig {
        source: "tin".into(),
        callback: "https://approvals.example/cb/tin/decision".into(),
        wait: Duration::from_millis(150),
        ttl: Duration::from_secs(60),
    };
    let gate = Arc::new(Gate::new(Box::new(inbox.clone()), KEY, cfg));
    let hub = Arc::new(Hub::new(Policy::from_toml(policy).unwrap(), TOKEN, Some(gate.clone())));
    (hub, inbox, gate)
}

fn spawn_agent(device: &str, addr: SocketAddr, token: &str, device_policy: &str) -> FakeDevice {
    let backend = FakeDevice::default();
    let calls = backend.clone();
    let server = Arc::new(Server::new(Box::new(backend), Policy::from_toml(device_policy).unwrap()));
    let (device, addr, token) = (device.to_string(), addr.to_string(), token.to_string());
    std::thread::spawn(move || {
        let _ = tin_core::agent::serve_connection(server, &device, &addr, &token);
    });
    calls
}

fn rpc(server: &Hub, method: &str, params: Value) -> Value {
    server
        .handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
        .expect("request has an id")
}

fn tool_names(server: &Hub) -> Vec<String> {
    rpc(server, "tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

fn wait_tools(server: &Hub, want: &[&str]) -> Vec<String> {
    let start = Instant::now();
    loop {
        let names = tool_names(server);
        if want.iter().all(|w| names.iter().any(|n| n == w)) {
            return names;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "tools {want:?} never appeared: {names:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn call(server: &Hub, name: &str, args: Value) -> Value {
    rpc(server, "tools/call", json!({ "name": name, "arguments": args }))["result"].clone()
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

fn signed(id: &str, action: &str) -> Vec<u8> {
    common::signed_at(id, action, &common::now_stamp())
}

#[test]
fn fabric_two_devices_route_namespaced_tools() {
    let (hub, inbox, _) = hub(HUB_POLICY);
    let addr = hub.listen("127.0.0.1:0").unwrap();
    let mac = spawn_agent("mac", addr, TOKEN, DEVICE_POLICY);
    let phone = spawn_agent("phone", addr, TOKEN, DEVICE_POLICY);
    let names = wait_tools(&hub, &["mac__clipboard_get", "phone__clipboard_get"]);

    let init = rpc(&hub, "initialize", json!({}));
    assert_eq!(init["result"]["serverInfo"]["name"], "tin-hub");
    assert!(names.contains(&"mac__clipboard_get".to_string()));
    assert!(names.contains(&"phone__clipboard_get".to_string()));
    assert!(names.contains(&"mac__clipboard_set".to_string()));
    assert!(names.contains(&"phone__clipboard_set".to_string()));
    for builtin in ["lease__request", "lease__revoke", "approval__wait"] {
        assert!(names.iter().any(|n| n == builtin), "missing {builtin}: {names:?}");
    }

    let r = call(&hub, "mac__clipboard_get", json!({}));
    assert_eq!(r["isError"], false, "{r}");
    let got: Value = serde_json::from_str(text(&r)).unwrap();
    assert_eq!(got["text"], "https://waymark.lab.hrabovskyi.online\n");
    assert_eq!(mac.ran("pbpaste").len(), 1);
    assert!(phone.ran("pbpaste").is_empty());

    let r = call(&hub, "phone__clipboard_get", json!({}));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(phone.ran("pbpaste").len(), 1);
    assert_eq!(mac.ran("pbpaste").len(), 1);
    assert!(inbox.items.lock().unwrap().is_empty(), "reads never ask");
}

#[test]
fn fabric_phone_verbs_route_and_lease_end_to_end_with_local_stop() {
    let (hub, inbox, gate) = hub(PHONE_HUB_POLICY);
    let addr = hub.listen("127.0.0.1:0").unwrap();
    let state = tin_core::agent::AgentState::new();
    let phone = spawn_phone_agent("phone", addr, TOKEN, PHONE_DEVICE_POLICY, Some(state.clone()));
    let names = wait_tools(&hub, &["phone__battery", "phone__tap"]);
    assert!(!names.iter().any(|n| n.starts_with("mac__")), "no Mac tools on a phone-only hub: {names:?}");
    assert!(names.iter().any(|n| n == "lease__request"));

    let r = call(&hub, "phone__battery", json!({}));
    assert_eq!(r["isError"], false, "{r}");
    let battery: Value = serde_json::from_str(text(&r)).unwrap();
    assert_eq!(battery["level_percent"], 80);
    assert_eq!(battery["status"], "discharging");
    assert!(inbox.items.lock().unwrap().is_empty(), "reads never ask on the phone namespace");

    let r = call(&hub, "phone__tap", json!({ "x": 540, "y": 1200 }));
    let ticket = r["structuredContent"]["ticket"].as_str().unwrap().to_string();
    assert_eq!(r["structuredContent"]["status"], "pending", "{r}");
    assert!(inbox.nth(0)["title"].as_str().unwrap().contains("phone__tap"));
    assert!(phone.ran("input").is_empty(), "a write waits before it runs");
    assert_eq!(gate.decide(&signed(&ticket, "run")).0, 200);
    let r = call(&hub, "approval__wait", json!({ "ticket": ticket }));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(phone.ran("input").len(), 1);
    assert_eq!(inbox.items.lock().unwrap().len(), 1);

    let r = call(&hub, "lease__request", json!({ "device": "phone", "verbs": ["phone__tap"], "seconds": 60 }));
    let ticket = r["structuredContent"]["ticket"].as_str().unwrap().to_string();
    assert_eq!(inbox.nth(1)["title"], "tin: allow phone to run phone__tap");
    assert_eq!(gate.decide(&signed(&ticket, "run")).0, 200);
    let r = call(&hub, "approval__wait", json!({ "ticket": ticket }));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["status"], "granted", "{r}");
    let lease = r["structuredContent"]["lease"].as_str().unwrap().to_string();
    assert!(!lease.is_empty());
    for (x, y) in [(10, 20), (30, 40)] {
        let r = call(&hub, "phone__tap", json!({ "x": x, "y": y }));
        assert_eq!(r["isError"], false, "{r}");
    }
    assert_eq!(phone.ran("input").len(), 3, "two leased taps ran after the one approved tap");
    assert_eq!(inbox.items.lock().unwrap().len(), 2, "one lease approval covers the tap sequence");

    let socket = format!("tin-agent-test-{}", std::process::id());
    let listener = tin_core::transport::bind(&socket).unwrap();
    let control_state = state.clone();
    std::thread::spawn(move || tin_core::agent::serve_control(control_state, listener));
    assert_eq!(tin_core::agent::stop_control(&socket).unwrap(), 1);
    assert!(state.is_revoked(&lease), "the local stop remembers the lease id");

    // The hub may still have the lease for a moment while it processes the stop notice; the device refuses
    // those calls. Once the hub drops the lease, the next tap asks for approval again and never runs early.
    let start = Instant::now();
    let r = loop {
        let r = call(&hub, "phone__tap", json!({ "x": 50, "y": 60 }));
        if r["structuredContent"]["status"] == "pending" {
            break r;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "hub never dropped the stopped lease: {r}");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(phone.ran("input").len(), 3, "stopped lease did not run on the device");
    let ticket = r["structuredContent"]["ticket"].as_str().unwrap().to_string();
    assert_eq!(inbox.items.lock().unwrap().len(), 3, "after the stop a new tap asks again");
    assert_eq!(gate.decide(&signed(&ticket, "run")).0, 200);
    let r = call(&hub, "approval__wait", json!({ "ticket": ticket }));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(phone.ran("input").len(), 4);
}

#[test]
fn fabric_write_waits_for_a_tap_then_runs() {
    let (hub, inbox, gate) = hub(HUB_POLICY);
    let addr = hub.listen("127.0.0.1:0").unwrap();
    let mac = spawn_agent("mac", addr, TOKEN, DEVICE_POLICY);
    wait_tools(&hub, &["mac__clipboard_set"]);

    let r = call(&hub, "mac__clipboard_set", json!({ "text": "hi from hub" }));
    let ticket = r["structuredContent"]["ticket"].as_str().unwrap().to_string();
    assert_eq!(r["structuredContent"]["status"], "pending", "{r}");
    assert_eq!(inbox.nth(0)["title"], "tin: mac__clipboard_set");
    assert!(mac.ran("osascript").is_empty(), "nothing runs before the decision");

    assert_eq!(gate.decide(&signed(&ticket, "run")).0, 200);
    let r = call(&hub, "approval__wait", json!({ "ticket": ticket }));
    assert_eq!(r["isError"], false, "{r}");
    let calls = mac.ran("osascript");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].last().unwrap(), "hi from hub");
    assert_eq!(inbox.items.lock().unwrap().len(), 1);
}

#[test]
fn fabric_one_lease_covers_a_write_sequence_then_expires() {
    let (hub, inbox, gate) = hub(HUB_POLICY);
    let addr = hub.listen("127.0.0.1:0").unwrap();
    let mac = spawn_agent("mac", addr, TOKEN, DEVICE_POLICY);
    wait_tools(&hub, &["mac__clipboard_set"]);

    let r = call(&hub, "lease__request", json!({ "device": "mac", "verbs": ["mac__clipboard_set"], "seconds": 1 }));
    let ticket = r["structuredContent"]["ticket"].as_str().unwrap().to_string();
    assert_eq!(inbox.nth(0)["title"], "tin: allow mac to run mac__clipboard_set");
    assert_eq!(gate.decide(&signed(&ticket, "run")).0, 200);
    let r = call(&hub, "approval__wait", json!({ "ticket": ticket }));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["status"], "granted", "{r}");
    let lease = r["structuredContent"]["lease"].as_str().unwrap().to_string();
    assert!(!lease.is_empty());
    assert_eq!(inbox.items.lock().unwrap().len(), 1);

    for text in ["first", "second"] {
        let r = call(&hub, "mac__clipboard_set", json!({ "text": text }));
        assert_eq!(r["isError"], false, "{r}");
        assert!(r["structuredContent"]["status"].is_null(), "covered by the lease, not pending: {r}");
    }
    let texts: Vec<String> = mac
        .ran("osascript")
        .iter()
        .map(|c| c.last().unwrap().clone())
        .collect();
    assert_eq!(texts, ["first", "second"]);
    assert_eq!(inbox.items.lock().unwrap().len(), 1, "one lease approval covers both writes");

    std::thread::sleep(Duration::from_millis(1100));
    let r = call(&hub, "mac__clipboard_set", json!({ "text": "after expiry" }));
    assert_eq!(r["structuredContent"]["status"], "pending", "an expired lease asks again: {r}");
    assert_eq!(inbox.items.lock().unwrap().len(), 2);
    let revoked = call(&hub, "lease__revoke", json!({ "lease": lease }));
    assert_eq!(revoked["structuredContent"]["ok"], false, "expired lease is already gone: {revoked}");
}

#[test]
fn fabric_hub_cannot_bypass_device_policy() {
    let read_only_device = r#"
[[allow]]
package = "system"
function = "clipboard_get"
"#;
    let (hub, _, _) = hub(HUB_POLICY);
    let addr = hub.listen("127.0.0.1:0").unwrap();
    let mac = spawn_agent("mac", addr, TOKEN, read_only_device);
    let names = wait_tools(&hub, &["mac__clipboard_get"]);
    assert!(!names.contains(&"mac__clipboard_set".to_string()), "device policy hides the denied write: {names:?}");
    let r = call(&hub, "mac__clipboard_set", json!({ "text": "must not run" }));
    assert_eq!(r["isError"], true, "{r}");
    assert!(mac.ran("osascript").is_empty());

    // Even a hub lease naming a tool the device's own policy denies never reaches the backend.
    let server = Server::new(
        Box::new(FakeDevice::default()),
        Policy::from_toml("[[allow]]\npackage = \"system\"\nfunction = \"clipboard_get\"").unwrap(),
    );
    let lease = json!({ "id": "lease-forged", "expires_at": 9_999_999_999u64, "verbs": ["system__clipboard_set"] });
    let r = server.agent_call("system__clipboard_set", &json!({ "text": "no" }), Some(&lease));
    assert_eq!(r["isError"], true);
    assert!(text(&r).contains("not allowed"));

    // A locally approved write still refuses when no live lease covers it (or it expired).
    let device = FakeDevice::default();
    let calls = device.clone();
    let server = Server::new(Box::new(device), Policy::from_toml(DEVICE_POLICY).unwrap());
    let r = server.agent_call("system__clipboard_set", &json!({ "text": "no lease" }), None);
    assert_eq!(r["isError"], true, "{r}");
    assert!(text(&r).contains("not covered by a live lease"), "{r}");
    let expired = json!({ "id": "old", "expires_at": 1u64, "verbs": ["system__clipboard_set"] });
    let r = server.agent_call("system__clipboard_set", &json!({ "text": "expired" }), Some(&expired));
    assert_eq!(r["isError"], true);
    assert!(calls.ran("osascript").is_empty());
}

#[test]
fn fabric_hub_rejects_bad_token() {
    use std::io::{BufRead, BufReader, Write};
    let (hub, _, _) = hub(HUB_POLICY);
    let addr = hub.listen("127.0.0.1:0").unwrap();
    let _bad = spawn_agent("mac", addr, "wrong-token", DEVICE_POLICY);
    let _good = spawn_agent("mac", addr, TOKEN, DEVICE_POLICY);
    wait_tools(&hub, &["mac__clipboard_get"]);

    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.write_all(b"{\"type\":\"hello\",\"device\":\"other\",\"token\":\"nope\"}\n").unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["type"], "error");
    assert_eq!(v["message"], "bad token");
    let names = tool_names(&hub);
    assert!(!names.iter().any(|n| n.starts_with("other__")), "refused device never listed: {names:?}");
}

#[test]
fn fabric_mcp_http_on_the_hub_port() {
    use std::io::{Read, Write};
    let (hub, _, _) = hub(HUB_POLICY);
    let addr = hub.listen("127.0.0.1:0").unwrap();
    let _mac = spawn_agent("mac", addr, TOKEN, DEVICE_POLICY);
    wait_tools(&hub, &["mac__clipboard_get"]);

    let http = |request: &str| -> (u16, String) {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let code = out.split_whitespace().nth(1).unwrap().parse().unwrap();
        let body = out.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
        (code, body)
    };
    let post = |host: &str, origin: Option<&str>, body: &Value| -> (u16, String) {
        let origin = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
        let body = body.to_string();
        http(&format!(
            "POST /mcp HTTP/1.1\r\nHost: {host}\r\n{origin}Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ))
    };

    // agentgateway reaches the hub by tailnet IP; an MCP client on the tailnet can call the same port.
    let (code, body) = post("100.64.0.4:8787", None, &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }));
    assert_eq!(code, 200, "{body}");
    let init: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "tin-hub");

    let (code, body) = post("127.0.0.1:8787", None, &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }));
    assert_eq!(code, 200, "{body}");
    let listed: Value = serde_json::from_str(&body).unwrap();
    assert!(listed["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "mac__clipboard_get"), "{body}");

    let call = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "mac__clipboard_get", "arguments": {} } });
    let (code, body) = post("100.64.0.4:8787", None, &call);
    assert_eq!(code, 200, "{body}");
    let result: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(result["result"]["isError"], false, "{body}");
    assert!(result["result"]["content"][0]["text"].as_str().unwrap().contains("waymark.lab.hrabovskyi.online"));

    // No browser rebinding or cross-site post on the shared port.
    let (code, _) = post("evil.example:8787", None, &call);
    assert_eq!(code, 403, "non-IP Host must be refused");
    let (code, _) = post("100.64.0.4:8787", Some("https://evil.example"), &call);
    assert_eq!(code, 403, "foreign Origin must be refused");

    let (code, body) = http("GET /health HTTP/1.1\r\nHost: 100.64.0.4:8787\r\nConnection: close\r\n\r\n");
    assert_eq!(code, 200, "{body}");
    assert_eq!(body, "{\"ok\":true}");
    let (code, _) = http("POST /approvals/decision HTTP/1.1\r\nHost: 100.64.0.4:8787\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
    assert_eq!(code, 404, "the hub port exposes no decision callback");
}

#[test]
fn fabric_mcp_http_requires_configured_bearer() {
    use std::io::{Read, Write};
    let hub = Arc::new(Hub::new(Policy::from_toml(HUB_POLICY).unwrap(), TOKEN, None).with_mcp_token(Some("mcp-test-secret".into())));
    let addr = hub.listen("127.0.0.1:0").unwrap();
    let send = |auth: Option<&str>| -> u16 {
        let auth = auth.map(|a| format!("Authorization: {a}\r\n")).unwrap_or_default();
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }).to_string();
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        write!(
            s,
            "POST /mcp HTTP/1.1\r\nHost: 100.64.0.4:8787\r\n{auth}Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out.split_whitespace().nth(1).unwrap().parse().unwrap()
    };
    assert_eq!(401, send(None), "missing bearer");
    assert_eq!(401, send(Some("Bearer wrong")), "wrong bearer");
    assert_eq!(401, send(Some("Basic mcp-test-secret")), "wrong scheme");
    assert_eq!(200, send(Some("Bearer mcp-test-secret")), "right bearer");
}

#[test]
fn fabric_mcp_http_moves_to_its_own_listener() {
    use std::io::{Read, Write};
    let hub = Arc::new(Hub::new(Policy::from_toml(HUB_POLICY).unwrap(), TOKEN, None).with_mcp_token(Some("mcp-test-secret".into())));
    let agents = hub.listen_agents("127.0.0.1:0").unwrap();
    let mcp = hub.listen_mcp("127.0.0.1:0").unwrap();
    let _mac = spawn_agent("mac", agents, TOKEN, DEVICE_POLICY);
    wait_tools(&hub, &["mac__clipboard_get"]);

    let http = |addr: SocketAddr, request: &str| -> String {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let _ = s.write_all(request.as_bytes());
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    };
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }).to_string();
    let post = |addr: SocketAddr, host: &str, auth: Option<&str>| -> String {
        let auth = auth.map(|a| format!("Authorization: {a}\r\n")).unwrap_or_default();
        http(addr, &format!("POST /mcp HTTP/1.1\r\nHost: {host}\r\n{auth}Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()))
    };

    // The tailnet-facing agent listener never speaks HTTP, not even with the bearer.
    let leaked = post(agents, "100.64.0.4:8787", Some("Bearer mcp-test-secret"));
    assert!(leaked.is_empty(), "agent port must not serve MCP HTTP: {leaked:?}");
    let leaked = http(agents, "GET /health HTTP/1.1\r\nHost: 127.0.0.1:8787\r\nConnection: close\r\n\r\n");
    assert!(leaked.is_empty(), "agent port must not serve /health: {leaked:?}");

    // The separate internal listener serves MCP behind the bearer and accepts a container Host from agentgateway.
    let out = post(mcp, "tin:8789", None);
    assert!(out.starts_with("HTTP/1.1 401 "), "{out:?}");
    let out = post(mcp, "tin:8789", Some("Bearer wrong"));
    assert!(out.starts_with("HTTP/1.1 401 "), "{out:?}");
    let out = post(mcp, "tin:8789", Some("Bearer mcp-test-secret"));
    assert!(out.starts_with("HTTP/1.1 200 "), "{out:?}");
    assert!(out.contains("tin-hub"), "{out}");
    let out = post(mcp, "evil.example:8789", Some("Bearer mcp-test-secret"));
    assert!(out.starts_with("HTTP/1.1 403 "), "dotted DNS Host must be refused: {out:?}");
    let out = http(mcp, "GET /health HTTP/1.1\r\nHost: tin:8789\r\nConnection: close\r\n\r\n");
    assert!(out.starts_with("HTTP/1.1 200 ") && out.ends_with("{\"ok\":true}"), "{out:?}");
    let out = http(mcp, "POST /approvals/decision HTTP/1.1\r\nHost: tin:8789\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
    assert!(out.starts_with("HTTP/1.1 404 "), "MCP listener exposes no decision callback: {out:?}");
}

const PRESENCE_HUB_POLICY: &str = r#"
[[allow]]
package = "phone"
function = "presence__show"

[[allow]]
package = "phone"
function = "presence__events"
"#;

const PRESENCE_DEVICE_POLICY: &str = r#"
[presence]
enabled = true

[[allow]]
package = "system"
function = "battery"
"#;

#[test]
fn fabric_presence_tools_route_and_writes_need_a_lease() {
    let (hub, inbox, gate) = hub(PRESENCE_HUB_POLICY);
    let addr = hub.listen("127.0.0.1:0").unwrap();
    let _phone = spawn_phone_agent("phone", addr, TOKEN, PRESENCE_DEVICE_POLICY, None);
    let names = wait_tools(&hub, &["phone__presence__show", "phone__presence__events"]);
    assert!(names.contains(&"phone__presence__show".to_string()), "{names:?}");
    assert!(names.contains(&"phone__presence__events".to_string()), "{names:?}");
    assert!(!names.contains(&"phone__presence__dismiss".to_string()), "only hub-policy names are exposed: {names:?}");

    // Reads run at once; the device policy enables Presence, so the event log is available.
    let r = call(&hub, "phone__presence__events", json!({}));
    assert_eq!(r["isError"], false, "{r}");
    let log: Value = serde_json::from_str(text(&r)).unwrap();
    assert!(log["events"].as_array().unwrap().is_empty());
    assert!(inbox.items.lock().unwrap().is_empty(), "reads never ask");

    // A show is a write: one lease approval covers it, then the event log on the phone has it.
    let r = call(&hub, "lease__request", json!({ "device": "phone", "verbs": ["phone__presence__show"], "seconds": 60 }));
    let ticket = r["structuredContent"]["ticket"].as_str().unwrap().to_string();
    assert_eq!(inbox.nth(0)["title"], "tin: allow phone to run phone__presence__show");
    assert_eq!(gate.decide(&signed(&ticket, "run")).0, 200);
    let r = call(&hub, "approval__wait", json!({ "ticket": ticket }));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["status"], "granted", "{r}");
    let lease = r["structuredContent"]["lease"].as_str().unwrap().to_string();

    let r = call(&hub, "phone__presence__show", json!({ "intent": "thinking", "lifetime": 30 }));
    assert_eq!(r["isError"], false, "{r}");
    let shown: Value = serde_json::from_str(text(&r)).unwrap();
    assert_eq!(shown["intent"], "thinking");
    assert_eq!(shown["status"], "shown");

    let r = call(&hub, "phone__presence__events", json!({}));
    let log: Value = serde_json::from_str(text(&r)).unwrap();
    assert_eq!(log["events"][0]["kind"], "shown");
    assert_eq!(log["events"][0]["intent"], "thinking");
    let revoked = call(&hub, "lease__revoke", json!({ "lease": lease }));
    assert_eq!(revoked["structuredContent"]["ok"], true, "{revoked}");
}
