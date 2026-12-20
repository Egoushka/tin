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
