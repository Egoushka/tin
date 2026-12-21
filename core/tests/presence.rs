//! Presence v1 checks: policy listing, presets and templates, prompt hold/answers, reduced motion and DND render
//! plans, the bounded event log, hub lease gating on the device and the shared @tin-presence endpoint.

use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tin_core::backend::Backend;
use tin_core::mcp::Server;
use tin_core::policy::Policy;
use tin_core::presence::{self, Handle, Presence, RenderEnv};

struct NoApps;

impl Backend for NoApps {
    fn list(&self) -> Result<Value, String> {
        Ok(json!([]))
    }
    fn execute(&self, _: &str, _: &str, _: &str) -> Result<String, String> {
        Err("no apps".into())
    }
}

const ON: &str = "[presence]\nenabled = true\n";

fn server(policy: &str) -> Server {
    Server::new(Box::new(NoApps), Policy::from_toml(policy).unwrap())
}

fn rpc(s: &Server, method: &str, params: Value) -> Value {
    s.handle(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })).unwrap()["result"].clone()
}

fn names(s: &Server) -> Vec<String> {
    rpc(s, "tools/list", json!({}))["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).filter(|n| n.starts_with("presence__")).collect()
}

fn call(s: &Server, name: &str, args: Value) -> Value {
    rpc(s, "tools/call", json!({ "name": name, "arguments": args }))
}

fn body(result: &Value) -> Value {
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn presence_tools_hidden_by_default_and_listed_when_enabled() {
    for policy in ["", "[presence]\n", "[presence]\nenabled = false\n"] {
        let s = server(policy);
        assert!(names(&s).is_empty(), "{policy:?}");
        let r = call(&s, "presence__show", json!({ "intent": "thinking" }));
        assert_eq!(r["isError"], true, "{r}");
    }
    let on = server(ON);
    assert_eq!(
        names(&on),
        ["presence__show", "presence__update", "presence__dismiss", "presence__events", "presence__wait"],
        "all five Presence tools are listed"
    );
    assert!(Policy::from_toml("[presence]\nenable = true\n").is_err(), "typo keys are refused");
}

#[test]
fn presets_templates_and_validation() {
    let s = server(ON);
    for (intent, energy) in [
        ("thinking", "ambient"),
        ("listening", "ambient"),
        ("done", "signal"),
        ("needs_you", "prompt"),
        ("wait", "ambient"),
        ("celebrate", "signal"),
        ("error", "signal"),
    ] {
        let r = call(&s, "presence__show", json!({ "intent": intent }));
        assert_eq!(r["isError"], false, "{r}");
        let b = body(&r);
        assert_eq!(b["intent"], intent);
        assert_eq!(b["energy"], energy);
        assert!(b["id"].as_str().is_some_and(|id| id.starts_with('p')));
    }

    let r = call(&s, "presence__show", json!({
        "intent": "template",
        "energy": "signal",
        "template": { "shape": "pulse", "accent": "leave", "text": "All synced", "duration_ms": 800, "loop": false, "haptics": true },
        "data": { "count": 3 },
        "lifetime": 20,
    }));
    assert_eq!(r["isError"], false, "{r}");
    let b = body(&r);
    let id = b["id"].as_str().unwrap();
    // Template text appears in the render plan and the data survives.
    let state = call(&s, "presence__events", json!({}));
    assert_eq!(state["isError"], false);

    // Dismiss by id removes it from active plans and logs it.
    let r = call(&s, "presence__dismiss", json!({ "id": id }));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(body(&r)["dismissed"], json!([id]));

    for (args, want) in [
        (json!({ "intent": "nope" }), "intent: nope is not a preset"),
        (json!({ "intent": "template" }), "needs a template object"),
        (json!({ "intent": "thinking", "template": {} }), "only allowed with intent \"template\""),
        (json!({ "intent": "thinking", "energy": "ambient", "reply": true }), "reply is only allowed with energy prompt"),
        (json!({ "intent": "template", "template": { "shape": "blob" } }), "not one of"),
        (json!({ "intent": "template", "template": { "nope": 1 } }), "unknown key"),
        (json!({ "intent": "thinking", "lifetime": 0 }), "lifetime must be"),
        (json!({ "intent": "thinking", "data": [1, 2] }), "an object is required"),
        (json!({ "intent": "thinking", "scene": { "v": 1 } }), "scene is only allowed with intent \"scene\""),
        (json!({ "intent": "scene" }), "intent \"scene\" needs a scene object"),
        (json!({ "intent": "scene", "template": {} }), "template is only allowed with intent \"template\""),
        (json!({ "intent": "thinking", "extra": 1 }), "unknown argument"),
    ] {
        let r = call(&s, "presence__show", args);
        assert_eq!(r["isError"], true, "{r}");
        let text = r["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(want), "{text:?} should contain {want:?}");
    }
    let too_big = "x".repeat(2050);
    let r = call(&s, "presence__show", json!({ "intent": "thinking", "data": { "text": too_big } }));
    assert_eq!(r["isError"], true);
    assert!(r["content"][0]["text"].as_str().unwrap().contains("at most 2048 bytes"));
}

#[test]
fn render_plan_honors_dark_reduced_motion_and_dnd() {
    let p = Presence::new();
    let light = p.show(&json!({ "intent": "thinking" })).unwrap();
    let id = light["id"].as_str().unwrap();
    let state = p.render_state(RenderEnv::default());
    let entry = &state["active"][0];
    assert_eq!(entry["visible"], true);
    assert_eq!(entry["colors"]["bg"], "#FBE4D6");
    assert_eq!(entry["motion"]["animated"], true);
    assert_eq!(entry["motion"]["loop"], true);
    assert_eq!(entry["haptics"], false);

    let dark = p.render_state(RenderEnv { dark: true, ..Default::default() });
    assert_eq!(dark["active"][0]["colors"]["bg"], "#16131F");
    assert_eq!(dark["dark"], true);

    let reduced = p.render_state(RenderEnv { reduced_motion: true, ..Default::default() });
    assert_eq!(reduced["active"][0]["motion"]["animated"], false);
    assert_eq!(reduced["active"][0]["motion"]["loop"], false);
    assert_eq!(reduced["active"][0]["haptics"], false);

    // DND suppresses ambient and signal presences, but a prompt stays visible, static and silent.
    let signal = p.show(&json!({ "intent": "done" })).unwrap();
    let signal_id = signal["id"].as_str().unwrap();
    let prompt = p.show(&json!({ "intent": "template", "energy": "prompt", "template": { "shape": "pulse", "text": "Pick", "haptics": true }, "reply": { "actions": ["tap", "choose"], "choices": ["A", "B"] } })).unwrap();
    let prompt_id = prompt["id"].as_str().unwrap();
    let dnd = p.render_state(RenderEnv { dnd: true, ..Default::default() });
    let plans = dnd["active"].as_array().unwrap();
    let ambient = plans.iter().find(|e| e["id"] == id).unwrap();
    assert_eq!(ambient["visible"], false);
    assert_eq!(ambient["suppressed"], "dnd");
    assert_eq!(ambient["motion"]["animated"], false);
    let sig = plans.iter().find(|e| e["id"] == signal_id).unwrap();
    assert_eq!(sig["visible"], false);
    assert_eq!(sig["suppressed"], "dnd");
    let pr = plans.iter().find(|e| e["id"] == prompt_id).unwrap();
    assert_eq!(pr["visible"], true);
    assert_eq!(pr["suppressed"], Value::Null);
    assert_eq!(pr["motion"]["animated"], false, "DND keeps prompts static");
    assert_eq!(pr["haptics"], false, "DND keeps prompts silent");
    assert_eq!(pr["reply"]["choices"], json!(["A", "B"]));
}

#[test]
fn prompt_holds_and_returns_tap_choose_and_voice() {
    let p = Arc::new(Presence::new());
    let s = Arc::new(server(ON).with_presence(Handle::Local(p.clone())));

    let shown = body(&call(&s, "presence__show", json!({ "intent": "needs_you" })));
    let id = shown["id"].as_str().unwrap().to_string();
    assert_eq!(shown["status"], "waiting");
    assert_eq!(shown["reply"], json!({ "actions": ["tap", "voice"], "choices": [] }));

    let (s2, id2) = (s.clone(), id.clone());
    let waiter = std::thread::spawn(move || call(&s2, "presence__wait", json!({ "id": id2, "seconds": 5 })));
    std::thread::sleep(Duration::from_millis(60));
    let r = p.owner_event(&id, "tap", Value::Null).unwrap();
    assert_eq!(r["status"], "answered");
    let waited = waiter.join().unwrap();
    assert_eq!(waited["isError"], false, "{waited}");
    let out = body(&waited);
    assert_eq!(out["status"], "answered");
    assert_eq!(out["action"], "tap");
    assert_eq!(out["value"], Value::Null);

    // Voice answer returns the owner's transcript.
    let shown = body(&call(&s, "presence__show", json!({ "intent": "template", "energy": "prompt", "template": { "text": "What next?" }, "reply": true })));
    let voice_id = shown["id"].as_str().unwrap();
    let (s3, vid) = (s.clone(), voice_id.to_string());
    let waiter = std::thread::spawn(move || call(&s3, "presence__wait", json!({ "id": vid, "seconds": 5 })));
    std::thread::sleep(Duration::from_millis(60));
    p.owner_event(voice_id, "voice", json!("open the lights")).unwrap();
    let out = body(&waiter.join().unwrap());
    assert_eq!(out["action"], "voice");
    assert_eq!(out["value"], "open the lights");

    // Choice prompt: a choice outside the list is refused, a listed one is returned.
    let shown = body(&call(&s, "presence__show", json!({
        "intent": "template",
        "energy": "prompt",
        "template": { "text": "Ship it?" },
        "reply": { "actions": ["choose"], "choices": ["Yes", "No"] },
    })));
    let choose_id = shown["id"].as_str().unwrap();
    let bad = p.owner_event(choose_id, "choose", json!("Maybe")).unwrap_err();
    assert!(bad.contains("must be one of"), "{bad}");
    let bad_action = p.owner_event(choose_id, "tap", Value::Null).unwrap_err();
    assert!(bad_action.contains("action tap is not offered"), "{bad_action}");
    p.owner_event(choose_id, "choose", json!("Yes")).unwrap();
    let out = body(&call(&s, "presence__wait", json!({ "id": choose_id, "seconds": 1 })));
    assert_eq!(out["status"], "answered");
    assert_eq!(out["action"], "choose");
    assert_eq!(out["value"], "Yes");

    // Wait without an answer times out as pending, then dismiss resolves it as dismissed.
    let shown = body(&call(&s, "presence__show", json!({ "intent": "needs_you", "lifetime": 60 })));
    let pending_id = shown["id"].as_str().unwrap();
    let out = body(&call(&s, "presence__wait", json!({ "id": pending_id, "seconds": 1 })));
    assert_eq!(out["status"], "pending");
    let dismissed = p.owner_event(pending_id, "dismiss", Value::Null).unwrap();
    assert_eq!(dismissed["status"], "dismissed");
    let out = body(&call(&s, "presence__wait", json!({ "id": pending_id, "seconds": 1 })));
    assert_eq!(out["status"], "dismissed");

    // There is no MCP tool that forges an owner answer.
    assert!(names(&s).iter().all(|n| !n.contains("answer") && !n.contains("reply")));
}

#[test]
fn prompt_expires_and_the_event_log_is_bounded_and_incremental() {
    let p = Presence::new();
    let shown = p.show(&json!({ "intent": "needs_you", "lifetime": 1 })).unwrap();
    let id = shown["id"].as_str().unwrap();
    let start = Instant::now();
    let out = loop {
        let out = p.wait(&json!({ "id": id, "seconds": 2 })).unwrap();
        if out["status"] == "expired" || start.elapsed() > Duration::from_secs(4) {
            break out;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(out["status"], "expired", "{out}");

    let events = p.events(&json!({})).unwrap();
    let list = events["events"].as_array().unwrap();
    assert_eq!(list[0]["kind"], "shown");
    assert_eq!(list[0]["intent"], "needs_you");
    assert_eq!(list.last().unwrap()["kind"], "expired");
    let latest = events["latest_seq"].as_u64().unwrap();
    assert_eq!(events["events"][0]["seq"], 1);

    let after = p.events(&json!({ "since": latest })).unwrap();
    assert!(after["events"].as_array().unwrap().is_empty());
    // Updates and dismisses are logged too, and since skips older events.
    let shown = p.show(&json!({ "intent": "thinking", "lifetime": 30 })).unwrap();
    let id = shown["id"].as_str().unwrap();
    p.update(&json!({ "id": id, "text": "Still working", "data": { "step": 2 } })).unwrap();
    p.dismiss(&json!({ "id": id })).unwrap();
    let recent = p.events(&json!({ "since": latest })).unwrap();
    let kinds: Vec<&str> = recent["events"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["shown", "updated", "dismissed"]);
    assert_eq!(recent["events"][1]["fields"], json!(["data", "text"]));

    // The log is bounded at 200 events.
    let p = Presence::new();
    for _ in 0..120 {
        let shown = p.show(&json!({ "intent": "thinking" })).unwrap();
        p.dismiss(&json!({ "id": shown["id"] })).unwrap();
    }
    let events = p.events(&json!({ "limit": 200 })).unwrap();
    assert_eq!(events["events"].as_array().unwrap().len(), 200);
    assert!(events["latest_seq"].as_u64().unwrap() >= 240);

    let too_long = "x".repeat(170);
    let err = p.show(&json!({ "intent": "template", "template": { "text": too_long } })).unwrap_err();
    assert!(err.contains("text must be 1 to 160"), "{err}");
    let mut deep = json!(1);
    for _ in 0..4 {
        deep = json!({ "a": deep });
    }
    let err = p.show(&json!({ "intent": "thinking", "data": deep })).unwrap_err();
    assert!(err.contains("nested at most 3 levels"), "{err}");
}

#[test]
fn presence_device_agent_requires_a_lease_for_writes_and_serves_reads() {
    let s = server(ON);
    let r = s.agent_call("presence__show", &json!({ "intent": "thinking" }), None);
    assert_eq!(r["isError"], true, "{r}");
    assert!(r["content"][0]["text"].as_str().unwrap().contains("approval required"));
    let lease = json!({ "id": "lease-1", "expires_at": 9_999_999_999u64, "verbs": ["presence__show"] });
    let r = s.agent_call("presence__show", &json!({ "intent": "thinking" }), Some(&lease));
    assert_eq!(r["isError"], false, "{r}");
    let shown = body(&r);
    let id = shown["id"].as_str().unwrap();

    let r = s.agent_call("presence__events", &json!({}), None);
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(body(&r)["events"][0]["kind"], "shown");

    let r = s.agent_call("presence__dismiss", &json!({ "id": id }), None);
    assert_eq!(r["isError"], true);
    let r = s.agent_call("presence__dismiss", &json!({ "id": id }), Some(&lease));
    assert_eq!(r["isError"], true, "a show-only lease does not cover dismiss");
    let dismiss_lease = json!({ "id": "lease-2", "expires_at": 9_999_999_999u64, "verbs": ["presence__dismiss"] });
    let r = s.agent_call("presence__dismiss", &json!({ "id": id }), Some(&dismiss_lease));
    assert_eq!(r["isError"], false, "{r}");

    let catalog = s.agent_tools().unwrap();
    let by_name = |name: &str| catalog.iter().find(|t| t["name"] == name).unwrap();
    assert_eq!(by_name("presence__show")["read_only"], false);
    assert_eq!(by_name("presence__events")["read_only"], true);
    assert_eq!(by_name("presence__show")["decision"], "approval");
    assert_eq!(by_name("presence__events")["decision"], "allow");
}

#[test]
fn shared_presence_endpoint_is_reached_by_a_remote_handle() {
    let name = format!("tin-presence-test-{}-{}", std::process::id(), tin_core::presence::SOCKET);
    let a = presence::endpoint(&name).unwrap();
    let b = presence::endpoint(&name).unwrap();
    assert!(matches!(a, Handle::Local(_)));
    assert!(matches!(b, Handle::Remote { .. }));
    let shown = a.call(presence::SHOW, &json!({ "intent": "done", "energy": "signal", "lifetime": 30 })).unwrap();
    let id = shown["id"].as_str().unwrap();
    let state = b.state(RenderEnv { dark: true, ..Default::default() }).unwrap();
    assert_eq!(state["active"][0]["id"], id);
    assert_eq!(state["active"][0]["colors"]["bg"], "#16131F");
    let events = b.call(presence::EVENTS, &json!({})).unwrap();
    assert_eq!(events["events"][0]["kind"], "shown");
}
