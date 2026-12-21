//! Presence v1: a typed channel from an agent to the owner's phone. Presets and small parameterized templates
//! render in the tin app; `ambient` fades itself, `signal` marks a state change, and `prompt` waits for a tap,
//! choice or voice answer and returns it to the waiting caller. Every show/update/dismiss/answer/expiry goes into
//! a bounded event log. Render plans apply the Living Bento palette, reduced motion, DND and dark/light live.

use crate::scene;
use crate::transport;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const SOCKET: &str = "tin-presence";
pub const SHOW: &str = "presence__show";
pub const UPDATE: &str = "presence__update";
pub const DISMISS: &str = "presence__dismiss";
pub const EVENTS: &str = "presence__events";
pub const WAIT: &str = "presence__wait";

const MAX_EVENTS: usize = 200;
const MAX_DATA: usize = 2048;
const MAX_TEXT: usize = 160;
const MAX_VOICE: usize = 500;
const MAX_LIFETIME: u64 = 3600;
const MAX_WAIT: u64 = 300;
const TERMINAL_KEEP: Duration = Duration::from_secs(600);

/// The renderer's environment, read again on every state request so settings changes apply live.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RenderEnv {
    pub reduced_motion: bool,
    pub dnd: bool,
    pub dark: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Energy {
    Ambient,
    Signal,
    Prompt,
}

impl Energy {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "ambient" => Some(Self::Ambient),
            "signal" => Some(Self::Signal),
            "prompt" => Some(Self::Prompt),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Ambient => "ambient",
            Self::Signal => "signal",
            Self::Prompt => "prompt",
        }
    }

    fn default_lifetime(self) -> u64 {
        match self {
            Self::Ambient => 5,
            Self::Signal => 10,
            Self::Prompt => 120,
        }
    }
}

struct Preset {
    name: &'static str,
    energy: Energy,
    shape: &'static str,
    accent: &'static str,
    text: &'static str,
    looped: bool,
}

const PRESETS: &[Preset] = &[
    Preset { name: "thinking", energy: Energy::Ambient, shape: "orb", accent: "next", text: "Thinking", looped: true },
    Preset { name: "listening", energy: Energy::Ambient, shape: "bars", accent: "leave", text: "Listening", looped: true },
    Preset { name: "done", energy: Energy::Signal, shape: "check", accent: "leave", text: "Done", looped: false },
    Preset { name: "needs_you", energy: Energy::Prompt, shape: "pulse", accent: "needs", text: "Needs you", looped: true },
    Preset { name: "wait", energy: Energy::Ambient, shape: "ring", accent: "muted", text: "One moment", looped: true },
    Preset { name: "celebrate", energy: Energy::Signal, shape: "wave", accent: "needs", text: "Nice", looped: false },
    Preset { name: "error", energy: Energy::Signal, shape: "cross", accent: "fault", text: "Something went wrong", looped: false },
];

const SHAPES: &[&str] = &["orb", "ring", "bars", "pulse", "check", "cross", "wave"];
const ACCENTS: &[&str] = &["needs", "leave", "next", "fault", "ink", "muted"];
const REPLY_ACTIONS: &[&str] = &["tap", "choose", "voice"];

struct Palette {
    bg: &'static str,
    ink: &'static str,
    muted: &'static str,
    surface: &'static str,
    edge: &'static str,
    needs: &'static str,
    leave: &'static str,
    next: &'static str,
    fault: &'static str,
}

const LIGHT: Palette = Palette {
    bg: "#FBE4D6",
    ink: "#1E1A2E",
    muted: "#5E5873",
    surface: "#FFFFFFB8",
    edge: "#1E1A2E14",
    needs: "#FF7A3D",
    leave: "#0B7A6A",
    next: "#4B3FD8",
    fault: "#A81E17",
};

const DARK: Palette = Palette {
    bg: "#16131F",
    ink: "#F3F0FA",
    muted: "#ABA5BF",
    surface: "#2A2638CC",
    edge: "#F3F0FA1A",
    needs: "#FF8A52",
    leave: "#3DD6BE",
    next: "#F3F0FA",
    fault: "#FF8A80",
};

fn palette(dark: bool) -> &'static Palette {
    if dark { &DARK } else { &LIGHT }
}

fn accent_hex(p: &Palette, accent: &str) -> &'static str {
    match accent {
        "needs" => p.needs,
        "leave" => p.leave,
        "next" => p.next,
        "fault" => p.fault,
        "muted" => p.muted,
        _ => p.ink,
    }
}

fn scene_color(token: &str, p: &Palette, accent: &'static str) -> &'static str {
    match token {
        "none" => "none",
        "accent" => accent,
        "muted" => p.muted,
        "surface" => p.surface,
        "edge" => p.edge,
        "needs" => p.needs,
        "leave" => p.leave,
        "next" => p.next,
        "fault" => p.fault,
        _ => p.ink,
    }
}

#[derive(Debug, Clone)]
struct ReplySpec {
    actions: Vec<String>,
    choices: Vec<String>,
}

#[derive(Debug, Clone)]
struct Response {
    action: String,
    value: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Active,
    Answered,
    Dismissed,
    Expired,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Answered => "answered",
            Self::Dismissed => "dismissed",
            Self::Expired => "expired",
        }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    id: String,
    order: u64,
    intent: String,
    energy: Energy,
    shape: String,
    accent: String,
    text: String,
    duration_ms: u64,
    looped: bool,
    haptics: bool,
    data: Value,
    scene: Option<Value>,
    reply: Option<ReplySpec>,
    status: Status,
    response: Option<Response>,
    created_at: u64,
    expires_at: u64,
    expires: Instant,
    terminal_at: Option<Instant>,
}

struct Inner {
    entries: Vec<Entry>,
    events: VecDeque<Value>,
    next_id: u64,
    next_seq: u64,
}

struct ParsedShow {
    intent: String,
    energy: Energy,
    shape: String,
    accent: String,
    text: String,
    duration_ms: u64,
    looped: bool,
    haptics: bool,
    data: Value,
    scene: Option<Value>,
    reply: Option<ReplySpec>,
    lifetime: u64,
}

pub struct Presence {
    inner: Mutex<Inner>,
    cv: Condvar,
}

impl Default for Presence {
    fn default() -> Self {
        Self::new()
    }
}

impl Presence {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner { entries: Vec::new(), events: VecDeque::new(), next_id: 0, next_seq: 0 }),
            cv: Condvar::new(),
        }
    }

    pub fn handles(name: &str) -> bool {
        matches!(name, SHOW | UPDATE | DISMISS | EVENTS | WAIT)
    }

    /// Read-only Presence tools run without a hub lease; show/update/dismiss change the phone UI.
    pub fn is_read_only(name: &str) -> bool {
        matches!(name, EVENTS | WAIT)
    }

    /// The MCP tool descriptions for the `presence__*` family.
    pub fn tools() -> Vec<Value> {
        let preset_names: Vec<&str> =
            PRESETS.iter().map(|p| p.name).chain(["template", "scene"]).collect();
        vec![
            json!({
                "name": SHOW,
                "title": "Show a presence on the phone",
                "annotations": crate::mcp::annotations("Show a presence on the phone", false, false),
                "description": "Show a preset (thinking, listening, done, needs_you, wait, celebrate, error), a small template, or a declarative scene on the phone. `energy` is ambient (subtle, self-fading), signal (clear state change) or prompt (interactive; waits for the owner's tap, choice or voice answer, then returns it to the caller with presence__wait). Under DND ambient and signal are suppressed and prompts stay static and silent; reduced motion makes every animation a still frame.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "intent": { "type": "string", "enum": preset_names, "description": "Preset name, \"template\" with a template object, or \"scene\" with a scene object." },
                        "energy": { "type": "string", "enum": ["ambient", "signal", "prompt"], "description": "Attention level. Defaults from the preset (needs_you is a prompt, thinking/listening/wait are ambient, done/celebrate/error are signals); reply implies prompt." },
                        "data": { "type": "object", "description": "Small JSON payload for the renderer (at most 2048 bytes, depth 3)." },
                        "lifetime": { "type": "integer", "minimum": 1, "maximum": MAX_LIFETIME, "description": "Seconds until it fades or expires. Defaults: ambient 5, signal 10, prompt 120." },
                        "reply": {
                            "description": "Prompt reply options. true uses tap and voice; an object may list actions (tap, choose, voice) and 1-4 choices for choose. Only valid with energy prompt.",
                            "anyOf": [
                                { "type": "boolean" },
                                {
                                    "type": "object",
                                    "properties": {
                                        "actions": { "type": "array", "items": { "type": "string", "enum": ["tap", "choose", "voice"] }, "minItems": 1, "maxItems": 3 },
                                        "choices": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 4 }
                                    },
                                    "additionalProperties": false
                                }
                            ]
                        },
                        "template": {
                            "type": "object",
                            "description": "Parameterized visual, only with intent \"template\".",
                            "properties": {
                                "shape": { "type": "string", "enum": SHAPES },
                                "text": { "type": "string", "maxLength": MAX_TEXT },
                                "accent": { "type": "string", "enum": ACCENTS },
                                "duration_ms": { "type": "integer", "minimum": 100, "maximum": 10000 },
                                "loop": { "type": "boolean" },
                                "haptics": { "type": "boolean", "description": "Ask for a haptic cue; ignored under reduced motion or DND." }
                            },
                            "additionalProperties": false
                        },
                        "scene": {
                            "type": "object",
                            "description": "Declarative vector scene, only with intent \"scene\". Fixed 100x100 canvas, at most 24 primitives (circle, rect, line, polyline), Living Bento palette tokens (fill/stroke: accent, ink, muted, surface, edge, needs, leave, next, fault, none), optional per-primitive `constraint` anchor, and bounded keyframe or spring animations over opacity/scale/rotate/translate_x/translate_y (and trim on polyline). Springs compile to 16 keyframes. No scripts or arbitrary colors.",
                            "properties": {
                                "version": { "type": "integer", "enum": [1] },
                                "label": { "type": "string", "maxLength": MAX_TEXT },
                                "duration_ms": { "type": "integer", "minimum": 100, "maximum": 10000 },
                                "loop": { "type": "boolean" },
                                "haptics": { "type": "boolean" },
                                "constraints": {
                                    "type": "object",
                                    "properties": {
                                        "fit": { "type": "string", "enum": ["contain", "fill"] },
                                        "align": { "type": "string", "enum": ["center", "top", "bottom", "left", "right"] },
                                        "safe_area": { "type": "number", "minimum": 0, "maximum": 20 }
                                    },
                                    "additionalProperties": false
                                },
                                "primitives": {
                                    "type": "array",
                                    "minItems": 1,
                                    "maxItems": 24,
                                    "items": {
                                        "type": "object",
                                        "description": "type circle (at,r), rect (at,size,radius), line (from,to) or polyline (points,closed); common fill/stroke/stroke_width/opacity/constraint/animation. Constraint anchors: canvas, center, top, bottom, left, right, top_left, top_right, bottom_left, bottom_right. Animation {kind: keyframes|spring, duration_ms, delay_ms, loop, tracks:[{prop, keys:[[at,value]]}|{prop, from, to}]} or spring stiffness/damping/mass. Props: opacity, scale, rotate, translate_x, translate_y, trim (polyline only)."
                                    }
                                }
                            },
                            "required": ["primitives"],
                            "additionalProperties": false
                        }
                    },
                    "required": ["intent"],
                    "additionalProperties": false
                }
            }),
            json!({
                "name": UPDATE,
                "title": "Update a live presence",
                "annotations": crate::mcp::annotations("Update a live presence", false, false),
                "description": "Update the data, text or lifetime of an active presence by id.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "data": { "type": "object" },
                        "text": { "type": "string", "maxLength": MAX_TEXT },
                        "lifetime": { "type": "integer", "minimum": 1, "maximum": MAX_LIFETIME }
                    },
                    "required": ["id"],
                    "additionalProperties": false
                }
            }),
            json!({
                "name": DISMISS,
                "title": "Dismiss a presence",
                "annotations": crate::mcp::annotations("Dismiss a presence", false, false),
                "description": "Dismiss one presence by id, or every active presence when id is omitted or \"*\".",
                "inputSchema": {
                    "type": "object",
                    "properties": { "id": { "type": "string" } },
                    "additionalProperties": false
                }
            }),
            json!({
                "name": EVENTS,
                "title": "Read the presence event log",
                "annotations": crate::mcp::annotations("Read the presence event log", true, false),
                "description": "Returns the bounded presence event log (shown, updated, answered, dismissed, expired) newer than `since`.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "since": { "type": "integer", "minimum": 0, "description": "Last sequence number already seen; only newer events are returned." },
                        "limit": { "type": "integer", "minimum": 1, "maximum": MAX_EVENTS }
                    },
                    "additionalProperties": false
                }
            }),
            json!({
                "name": WAIT,
                "title": "Wait for a prompt answer",
                "annotations": crate::mcp::annotations("Wait for a prompt answer", true, false),
                "description": "Waits up to `seconds` for the owner to answer a prompt presence (tap, choose or voice) and returns {status: answered, action, value}, or dismissed/expired/pending when it timed out.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "seconds": { "type": "integer", "minimum": 1, "maximum": MAX_WAIT, "description": "Longest wait this call; default 30." }
                    },
                    "required": ["id"],
                    "additionalProperties": false
                }
            }),
        ]
    }

    pub fn call(&self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            SHOW => self.show(args),
            UPDATE => self.update(args),
            DISMISS => self.dismiss(args),
            EVENTS => self.events(args),
            WAIT => self.wait(args),
            other => Err(format!("unknown presence tool: {other}")),
        }
    }

    pub fn show(&self, args: &Value) -> Result<Value, String> {
        let parsed = parse_show(args)?;
        let now_unix = unix_secs();
        let mut inner = self.inner.lock().unwrap();
        self.expire_locked(&mut inner);
        self.prune_locked(&mut inner);
        inner.next_id += 1;
        let order = inner.next_id;
        let id = format!("p-{:x}-{order}", unix_ms());
        let entry = Entry {
            id: id.clone(),
            order,
            intent: parsed.intent.clone(),
            energy: parsed.energy,
            shape: parsed.shape,
            accent: parsed.accent,
            text: parsed.text,
            duration_ms: parsed.duration_ms,
            looped: parsed.looped,
            haptics: parsed.haptics,
            data: parsed.data,
            scene: parsed.scene,
            reply: parsed.reply,
            status: Status::Active,
            response: None,
            created_at: now_unix,
            expires_at: now_unix + parsed.lifetime,
            expires: Instant::now() + Duration::from_secs(parsed.lifetime),
            terminal_at: None,
        };
        let reply_json = entry.reply.as_ref().map(|r| json!({ "actions": r.actions, "choices": r.choices }));
        let expires_at = entry.expires_at;
        let energy = entry.energy;
        let interactive = entry.reply.is_some();
        self.log_event(
            &mut inner,
            "shown",
            &id,
            Some(json!({ "intent": &parsed.intent, "energy": parsed.energy.as_str() })),
        );
        inner.entries.push(entry);
        let status = if interactive { "waiting" } else { "shown" };
        let mut out = json!({
            "id": id,
            "status": status,
            "intent": parsed.intent,
            "energy": energy.as_str(),
            "expires_at": expires_at,
        });
        if let Some(r) = reply_json {
            out["reply"] = r;
        }
        if args.get("scene").is_some_and(|v| !v.is_null()) {
            out["scene"] = json!(true);
        }
        Ok(out)
    }

    pub fn update(&self, args: &Value) -> Result<Value, String> {
        let m = args_object(args, &["id", "data", "lifetime", "text"])?;
        let id = required_str(m, "id")?;
        let data = m.get("data").map(valid_data).transpose()?;
        let text = m.get("text").map(valid_text).transpose()?;
        let lifetime = m.get("lifetime").map(valid_lifetime).transpose()?;
        if data.is_none() && text.is_none() && lifetime.is_none() {
            return Err("nothing to update: give data, text or lifetime".into());
        }
        let mut inner = self.inner.lock().unwrap();
        self.expire_locked(&mut inner);
        let now = Instant::now();
        let entry = inner
            .entries
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| format!("unknown presence id: {id}"))?;
        if entry.status != Status::Active {
            return Err(format!("presence {id} is not active ({})", entry.status.as_str()));
        }
        if let Some(d) = data {
            entry.data = d;
        }
        if let Some(t) = text {
            entry.text = t;
        }
        let mut fields = Vec::new();
        if args.get("data").is_some() {
            fields.push("data");
        }
        if args.get("text").is_some() {
            fields.push("text");
        }
        if let Some(secs) = lifetime {
            let now_unix = unix_secs();
            entry.expires = now + Duration::from_secs(secs);
            entry.expires_at = now_unix + secs;
            fields.push("lifetime");
        }
        let expires_at = entry.expires_at;
        self.log_event(&mut inner, "updated", &id, Some(json!({ "fields": fields })));
        Ok(json!({ "ok": true, "id": id, "expires_at": expires_at }))
    }

    pub fn dismiss(&self, args: &Value) -> Result<Value, String> {
        let m = args_object(args, &["id"])?;
        let id = match m.get("id") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s == "*" => None,
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => return Err("id: a non-empty string is required".into()),
        };
        let mut inner = self.inner.lock().unwrap();
        self.expire_locked(&mut inner);
        let mut dismissed = Vec::new();
        let mut missing = None;
        let now = Instant::now();
        match id {
            Some(id) => {
                if let Some(entry) = inner.entries.iter_mut().find(|e| e.id == id) {
                    if entry.status == Status::Active {
                        entry.status = Status::Dismissed;
                        entry.terminal_at = Some(now);
                        dismissed.push(id);
                    }
                } else {
                    missing = Some(id);
                }
            }
            None => {
                for entry in inner.entries.iter_mut() {
                    if entry.status == Status::Active {
                        entry.status = Status::Dismissed;
                        entry.terminal_at = Some(now);
                        dismissed.push(entry.id.clone());
                    }
                }
            }
        }
        if let Some(id) = missing {
            return Err(format!("unknown presence id: {id}"));
        }
        for id in &dismissed {
            self.log_event(&mut inner, "dismissed", id, Some(json!({ "by": "agent" })));
        }
        if !dismissed.is_empty() {
            self.cv.notify_all();
        }
        Ok(json!({ "ok": true, "dismissed": dismissed }))
    }

    pub fn events(&self, args: &Value) -> Result<Value, String> {
        let m = args_object(args, &["since", "limit"])?;
        let since = match m.get("since") {
            None | Some(Value::Null) => 0,
            Some(v) => v.as_u64().ok_or("since must be a non-negative integer")?,
        };
        let limit = match m.get("limit") {
            None | Some(Value::Null) => 50,
            Some(v) => v.as_u64().ok_or("limit must be a positive integer")?.clamp(1, MAX_EVENTS as u64) as usize,
        };
        let mut inner = self.inner.lock().unwrap();
        self.expire_locked(&mut inner);
        let list: Vec<Value> = inner
            .events
            .iter()
            .filter(|e| e.get("seq").and_then(Value::as_u64).is_some_and(|s| s > since))
            .take(limit)
            .cloned()
            .collect();
        Ok(json!({ "events": list, "latest_seq": inner.next_seq }))
    }

    pub fn wait(&self, args: &Value) -> Result<Value, String> {
        let m = args_object(args, &["id", "seconds"])?;
        let id = required_str(m, "id")?;
        let seconds = match m.get("seconds") {
            None | Some(Value::Null) => 30,
            Some(v) => {
                let s = v.as_u64().ok_or("seconds must be an integer from 1 to 300")?;
                if !(1..=MAX_WAIT).contains(&s) {
                    return Err(format!("seconds must be 1 to {MAX_WAIT}"));
                }
                s
            }
        };
        let deadline = Instant::now() + Duration::from_secs(seconds);
        let mut inner = self.inner.lock().unwrap();
        loop {
            self.expire_locked(&mut inner);
            let Some(entry) = inner.entries.iter().find(|e| e.id == id).cloned() else {
                return Err(format!("unknown presence id: {id}"));
            };
            if entry.energy != Energy::Prompt || entry.reply.is_none() {
                return Err(format!("presence {id} is not an interactive prompt"));
            }
            match entry.status {
                Status::Answered => {
                    let r = entry.response.as_ref().ok_or("presence answered without a response")?;
                    return Ok(json!({ "id": id, "status": "answered", "action": r.action, "value": r.value }));
                }
                Status::Dismissed => return Ok(json!({ "id": id, "status": "dismissed" })),
                Status::Expired => return Ok(json!({ "id": id, "status": "expired" })),
                Status::Active => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Ok(json!({ "id": id, "status": "pending" }));
                    }
                    let until_expiry = entry.expires.saturating_duration_since(now);
                    let wait_for = (deadline - now).min(until_expiry);
                    if wait_for.is_zero() {
                        continue;
                    }
                    let (guard, _) = self.cv.wait_timeout(inner, wait_for).map_err(|e| e.to_string())?;
                    inner = guard;
                }
            }
        }
    }

    /// The renderer's poll: active presences with a plan for this environment, or invisible when DND suppresses them.
    pub fn render_state(&self, env: RenderEnv) -> Value {
        let mut inner = self.inner.lock().unwrap();
        self.expire_locked(&mut inner);
        let mut active: Vec<&Entry> = inner.entries.iter().filter(|e| e.status == Status::Active).collect();
        active.sort_by_key(|e| e.order);
        let plans: Vec<Value> = active.into_iter().map(|e| render_plan(e, env)).collect();
        json!({
            "active": plans,
            "reduced_motion": env.reduced_motion,
            "dnd": env.dnd,
            "dark": env.dark,
            "surface": "tin_presence",
        })
    }

    /// An owner event from the renderer (tap/choose/voice/dismiss). This is not an MCP tool.
    pub fn owner_event(&self, id: &str, action: &str, value: Value) -> Result<Value, String> {
        if id.is_empty() {
            return Err("id is required".into());
        }
        let mut inner = self.inner.lock().unwrap();
        self.expire_locked(&mut inner);
        let now = Instant::now();
        let entry = inner
            .entries
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| format!("unknown presence id: {id}"))?;
        if entry.status != Status::Active {
            return Err(format!("presence {id} is not active ({})", entry.status.as_str()));
        }
        if action == "dismiss" {
            entry.status = Status::Dismissed;
            entry.terminal_at = Some(now);
            self.log_event(&mut inner, "dismissed", id, Some(json!({ "by": "owner" })));
            self.cv.notify_all();
            return Ok(json!({ "ok": true, "id": id, "status": "dismissed" }));
        }
        if entry.energy != Energy::Prompt {
            return Err(format!("presence {id} is not an interactive prompt"));
        }
        let reply = entry.reply.clone().ok_or_else(|| format!("presence {id} is not an interactive prompt"))?;
        if !reply.actions.iter().any(|a| a == action) {
            return Err(format!(
                "action {action} is not offered by this prompt (allowed: {})",
                reply.actions.join(", ")
            ));
        }
        let value = match action {
            "tap" => Value::Null,
            "choose" => {
                let v = value.as_str().ok_or("choose needs a string value")?;
                if !reply.choices.iter().any(|c| c == v) {
                    return Err(format!("choose value must be one of: {}", reply.choices.join(", ")));
                }
                Value::String(v.to_string())
            }
            "voice" => {
                let v = value.as_str().ok_or("voice needs a text value")?;
                let n = v.chars().count();
                if n == 0 || n > MAX_VOICE || v.chars().any(|c| c.is_control()) {
                    return Err(format!("voice value must be 1 to {MAX_VOICE} characters without control characters"));
                }
                Value::String(v.to_string())
            }
            other => return Err(format!("unknown reply action: {other}")),
        };
        entry.status = Status::Answered;
        entry.response = Some(Response { action: action.to_string(), value: value.clone() });
        entry.terminal_at = Some(now);
        self.log_event(&mut inner, "answered", id, Some(json!({ "action": action, "value": value })));
        self.cv.notify_all();
        Ok(json!({ "ok": true, "id": id, "status": "answered", "action": action, "value": value }))
    }

    fn expire_locked(&self, inner: &mut Inner) {
        let now = Instant::now();
        let expired: Vec<(String, String, String)> = inner
            .entries
            .iter()
            .filter(|e| e.status == Status::Active && e.expires <= now)
            .map(|e| (e.id.clone(), e.intent.clone(), e.energy.as_str().to_string()))
            .collect();
        if expired.is_empty() {
            return;
        }
        for (id, intent, energy) in expired {
            if let Some(e) = inner.entries.iter_mut().find(|e| e.id == id) {
                e.status = Status::Expired;
                e.terminal_at = Some(now);
            }
            self.log_event(inner, "expired", &id, Some(json!({ "intent": intent, "energy": energy })));
        }
        self.cv.notify_all();
    }

    fn prune_locked(&self, inner: &mut Inner) {
        let now = Instant::now();
        inner.entries.retain(|e| {
            e.status == Status::Active
                || e.terminal_at.is_none_or(|t| now.saturating_duration_since(t) < TERMINAL_KEEP)
        });
    }

    fn log_event(&self, inner: &mut Inner, kind: &str, id: &str, extra: Option<Value>) {
        inner.next_seq += 1;
        let seq = inner.next_seq;
        let mut event = Map::new();
        event.insert("seq".into(), json!(seq));
        event.insert("at".into(), json!(unix_secs()));
        event.insert("kind".into(), json!(kind));
        event.insert("id".into(), json!(id));
        if let Some(Value::Object(extra)) = extra {
            for (k, v) in extra {
                event.insert(k, v);
            }
        }
        inner.events.push_back(Value::Object(event));
        while inner.events.len() > MAX_EVENTS {
            inner.events.pop_front();
        }
    }
}

fn render_plan(entry: &Entry, env: RenderEnv) -> Value {
    let suppressed = if env.dnd && entry.energy != Energy::Prompt { Some("dnd") } else { None };
    let visible = entry.status == Status::Active && suppressed.is_none();
    let pixel_dnd = env.dnd && entry.energy == Energy::Prompt;
    let animated = visible && !env.reduced_motion && !pixel_dnd;
    let looped = entry.looped && animated;
    let haptics = entry.haptics && visible && !env.reduced_motion && !env.dnd;
    let p = palette(env.dark);
    let accent = accent_hex(p, &entry.accent);
    let scene = entry.scene.as_ref().map(|plan| {
        scene::resolve_colors(plan, &|token| scene_color(token, p, accent))
    });
    let remainder = entry.expires.saturating_duration_since(Instant::now()).as_secs();
    json!({
        "id": entry.id,
        "intent": entry.intent,
        "energy": entry.energy.as_str(),
        "visible": visible,
        "suppressed": suppressed,
        "surface": "tin_presence",
        "shape": entry.shape,
        "text": entry.text,
        "accent": entry.accent,
        "accent_color": accent,
        "colors": {
            "bg": p.bg,
            "ink": p.ink,
            "muted": p.muted,
            "surface": p.surface,
            "edge": p.edge,
            "accent": accent,
        },
        "motion": { "animated": animated, "duration_ms": entry.duration_ms, "loop": looped },
        "haptics": haptics,
        "reply": entry.reply.as_ref().map(|r| json!({ "actions": r.actions, "choices": r.choices })),
        "scene": scene,
        "data": entry.data,
        "created_at": entry.created_at,
        "expires_at": entry.expires_at,
        "remaining_secs": remainder,
    })
}

fn parse_show(args: &Value) -> Result<ParsedShow, String> {
    let m = args_object(args, &["intent", "energy", "data", "lifetime", "reply", "template", "scene"])?;
    let intent = required_str(m, "intent")?;
    let preset = PRESETS.iter().find(|p| p.name == intent);
    if preset.is_none() && intent != "template" && intent != "scene" {
        return Err(format!(
            "intent: {intent} is not a preset ({}, \"template\" or \"scene\")",
            PRESETS.iter().map(|p| p.name).collect::<Vec<_>>().join(", ")
        ));
    }
    let data = match m.get("data") {
        None | Some(Value::Null) => json!({}),
        Some(v) => valid_data(v)?,
    };
    let template = match m.get("template") {
        None | Some(Value::Null) => None,
        Some(v) => {
            if intent != "template" {
                return Err("template is only allowed with intent \"template\"".into());
            }
            Some(parse_template(v, &data)?)
        }
    };
    if intent == "template" && template.is_none() {
        return Err("intent \"template\" needs a template object".into());
    }
    let scene = match m.get("scene") {
        None | Some(Value::Null) => None,
        Some(v) => {
            if intent != "scene" {
                return Err("scene is only allowed with intent \"scene\"".into());
            }
            Some(scene::parse(v, 1200)?)
        }
    };
    if intent == "scene" && scene.is_none() {
        return Err("intent \"scene\" needs a scene object".into());
    }
    let explicit_energy = match m.get("energy") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => match Energy::parse(s) {
            Some(e) => Some(e),
            None => return Err("energy must be ambient, signal or prompt".into()),
        },
        Some(_) => return Err("energy must be a string: ambient, signal or prompt".into()),
    };
    let reply_raw = m.get("reply");
    let reply_absent = matches!(reply_raw, None | Some(Value::Null) | Some(Value::Bool(false)));
    let reply_requests_prompt = matches!(reply_raw, Some(Value::Bool(true)) | Some(Value::Object(_)));
    let energy = explicit_energy
        .or_else(|| {
            if reply_requests_prompt {
                Some(Energy::Prompt)
            } else {
                preset.map(|p| p.energy)
            }
        })
        .unwrap_or(Energy::Ambient);
    if energy != Energy::Prompt && !reply_absent {
        return Err("reply is only allowed with energy prompt".into());
    }
    let reply = match energy {
        Energy::Prompt => match reply_raw {
            None | Some(Value::Null) | Some(Value::Bool(true)) => Some(default_reply()),
            Some(Value::Bool(false)) => return Err("energy prompt cannot have reply false".into()),
            Some(v) => Some(parse_reply(v)?),
        },
        _ => None,
    };
    let lifetime = match m.get("lifetime") {
        None | Some(Value::Null) => energy.default_lifetime(),
        Some(v) => valid_lifetime(v)?,
    };
    let (shape, accent, text, duration_ms, looped, haptics, scene_plan) = match (&template, &scene, preset) {
        (Some(t), _, _) => (
            t.shape.clone(),
            t.accent.clone(),
            t.text.clone(),
            t.duration_ms,
            t.looped,
            t.haptics,
            None,
        ),
        (_, Some(s), _) => {
            let fallback = data.get("text").and_then(Value::as_str).filter(|t| valid_text_str(t)).unwrap_or("");
            (
                "scene".to_string(),
                "next".to_string(),
                s.label.clone().unwrap_or_else(|| fallback.to_string()),
                s.duration_ms,
                s.looped,
                s.haptics,
                Some(s.plan.clone()),
            )
        }
        (_, _, Some(p)) => (
            p.shape.to_string(),
            p.accent.to_string(),
            p.text.to_string(),
            1200,
            p.looped,
            false,
            None,
        ),
        (None, None, None) => unreachable!("checked above"),
    };
    Ok(ParsedShow {
        intent: intent.to_string(),
        energy,
        shape,
        accent,
        text,
        duration_ms,
        looped,
        haptics,
        data,
        scene: scene_plan,
        reply,
        lifetime,
    })
}

struct ParsedTemplate {
    shape: String,
    accent: String,
    text: String,
    duration_ms: u64,
    looped: bool,
    haptics: bool,
}

fn parse_template(v: &Value, data: &Value) -> Result<ParsedTemplate, String> {
    let m = v.as_object().ok_or("template must be an object")?;
    for k in m.keys() {
        if !matches!(k.as_str(), "shape" | "text" | "accent" | "duration_ms" | "loop" | "haptics") {
            return Err(format!("template: unknown key: {k}"));
        }
    }
    let shape = match m.get("shape") {
        None | Some(Value::Null) => "orb",
        Some(Value::String(s)) if SHAPES.contains(&s.as_str()) => s.as_str(),
        Some(Value::String(s)) => return Err(format!("template shape: {s} is not one of {}", SHAPES.join(", "))),
        Some(_) => return Err("template shape must be a string".into()),
    };
    let accent = match m.get("accent") {
        None | Some(Value::Null) => "ink",
        Some(Value::String(s)) if ACCENTS.contains(&s.as_str()) => s.as_str(),
        Some(Value::String(s)) => return Err(format!("template accent: {s} is not one of {}", ACCENTS.join(", "))),
        Some(_) => return Err("template accent must be a string".into()),
    };
    let default_text = data.get("text").and_then(Value::as_str).filter(|s| valid_text_str(s)).unwrap_or("tin");
    let text = match m.get("text") {
        None | Some(Value::Null) => default_text.to_string(),
        Some(v) => valid_text(v)?,
    };
    let duration_ms = match m.get("duration_ms") {
        None | Some(Value::Null) => 1200,
        Some(v) => {
            let n = v.as_u64().ok_or("template duration_ms must be an integer from 100 to 10000")?;
            if !(100..=10_000).contains(&n) {
                return Err("template duration_ms must be 100 to 10000".into());
            }
            n
        }
    };
    let looped = match m.get("loop") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("template loop must be a boolean".into()),
    };
    let haptics = match m.get("haptics") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("template haptics must be a boolean".into()),
    };
    Ok(ParsedTemplate {
        shape: shape.to_string(),
        accent: accent.to_string(),
        text,
        duration_ms,
        looped,
        haptics,
    })
}

fn default_reply() -> ReplySpec {
    ReplySpec { actions: vec!["tap".into(), "voice".into()], choices: Vec::new() }
}

fn parse_reply(v: &Value) -> Result<ReplySpec, String> {
    let m = v.as_object().ok_or("reply must be true, false, or an object with actions and choices")?;
    for k in m.keys() {
        if !matches!(k.as_str(), "actions" | "choices") {
            return Err(format!("reply: unknown key: {k}"));
        }
    }
    let choices: Vec<String> = match m.get("choices") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => {
            if a.is_empty() || a.len() > 4 {
                return Err("reply choices: 1 to 4 strings are required".into());
            }
            let mut out: Vec<String> = Vec::new();
            for c in a {
                let s = c.as_str().ok_or("reply choices must be strings")?;
                let n = s.chars().count();
                if n == 0 || n > 32 || s.chars().any(|ch| ch.is_control()) {
                    return Err("reply choices must be 1 to 32 characters without control characters".into());
                }
                if out.iter().any(|x| x == s) {
                    return Err(format!("reply choices: {s} is listed twice"));
                }
                out.push(s.to_string());
            }
            out
        }
        Some(_) => return Err("reply choices must be an array of strings".into()),
    };
    let actions: Vec<String> = match m.get("actions") {
        None | Some(Value::Null) => {
            let mut a = vec!["tap".to_string(), "voice".to_string()];
            if !choices.is_empty() {
                a.push("choose".to_string());
            }
            a
        }
        Some(Value::Array(a)) => {
            if a.is_empty() {
                return Err("reply actions: at least one action is required".into());
            }
            let mut out = Vec::new();
            for x in a {
                let s = x.as_str().ok_or("reply actions must be strings")?;
                if !REPLY_ACTIONS.contains(&s) {
                    return Err(format!("reply action {s} is not one of {}", REPLY_ACTIONS.join(", ")));
                }
                if out.iter().any(|o| o == s) {
                    return Err(format!("reply action {s} is listed twice"));
                }
                out.push(s.to_string());
            }
            out
        }
        Some(_) => return Err("reply actions must be an array of strings".into()),
    };
    if actions.iter().any(|a| a == "choose") && choices.is_empty() {
        return Err("reply choose needs 1 to 4 choices".into());
    }
    if !choices.is_empty() && !actions.iter().any(|a| a == "choose") {
        return Err("reply choices need choose in actions".into());
    }
    Ok(ReplySpec { actions, choices })
}

fn args_object<'a>(args: &'a Value, allowed: &[&str]) -> Result<&'a Map<String, Value>, String> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    let m = match args {
        Value::Null => EMPTY.get_or_init(Map::new),
        Value::Object(m) => m,
        _ => return Err("arguments must be an object".into()),
    };
    if let Some(k) = m.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("unknown argument: {k}"));
    }
    Ok(m)
}

fn required_str(m: &Map<String, Value>, key: &str) -> Result<String, String> {
    match m.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Ok(s.clone()),
        _ => Err(format!("{key}: a non-empty string is required")),
    }
}

fn valid_lifetime(v: &Value) -> Result<u64, String> {
    let n = v.as_u64().ok_or("lifetime must be an integer from 1 to 3600 seconds")?;
    if !(1..=MAX_LIFETIME).contains(&n) {
        return Err(format!("lifetime must be 1 to {MAX_LIFETIME} seconds"));
    }
    Ok(n)
}

fn valid_text(v: &Value) -> Result<String, String> {
    let s = v.as_str().ok_or("text must be a string")?;
    if !valid_text_str(s) {
        return Err(format!("text must be 1 to {MAX_TEXT} characters without control characters"));
    }
    Ok(s.to_string())
}

fn valid_text_str(s: &str) -> bool {
    let n = s.chars().count();
    n > 0 && n <= MAX_TEXT && !s.chars().any(|c| c.is_control())
}

fn valid_data(v: &Value) -> Result<Value, String> {
    if !v.is_object() {
        return Err("data: an object is required".into());
    }
    let bytes = serde_json::to_vec(v).map_err(|e| format!("data: {e}"))?;
    if bytes.len() > MAX_DATA {
        return Err(format!("data: at most {MAX_DATA} bytes"));
    }
    if depth(v) > 3 {
        return Err("data: nested at most 3 levels".into());
    }
    Ok(v.clone())
}

fn depth(v: &Value) -> usize {
    match v {
        Value::Array(a) => 1 + a.iter().map(depth).max().unwrap_or(0),
        Value::Object(o) => 1 + o.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// Either an in-process Presence or a client of the process that hosts `@tin-presence`.
#[derive(Clone)]
pub enum Handle {
    Local(Arc<Presence>),
    Remote { socket: String },
}

impl Handle {
    pub fn call(&self, name: &str, args: &Value) -> Result<Value, String> {
        match self {
            Self::Local(p) => p.call(name, args),
            Self::Remote { socket } => {
                let timeout = if name == WAIT { MAX_WAIT + 30 } else { 10 };
                let reply = rpc(socket, &json!({ "op": "call", "tool": name, "args": args }), Duration::from_secs(timeout))?;
                Ok(reply)
            }
        }
    }

    pub fn state(&self, env: RenderEnv) -> Result<Value, String> {
        match self {
            Self::Local(p) => Ok(p.render_state(env)),
            Self::Remote { socket } => rpc(socket, &json!({ "op": "state", "env": env }), Duration::from_secs(5)),
        }
    }

    pub fn owner_event(&self, id: &str, action: &str, value: Value) -> Result<Value, String> {
        match self {
            Self::Local(p) => p.owner_event(id, action, value),
            Self::Remote { socket } => rpc(
                socket,
                &json!({ "op": "event", "id": id, "action": action, "value": value }),
                Duration::from_secs(5),
            ),
        }
    }
}

pub fn default_socket() -> String {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    {
        SOCKET.to_string()
    }
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    {
        std::env::temp_dir().join(format!("tin-presence-{}", unsafe { libc::getuid() })).to_string_lossy().into_owned()
    }
}

/// Hosts `@tin-presence` when no process owns it yet; otherwise proxies to the process that does. On the phone
/// `tin serve` and `tin agent` both start, so they share one Presence through this socket.
pub fn endpoint(socket: &str) -> Result<Handle, String> {
    if transport::connect(socket).is_ok() {
        return Ok(Handle::Remote { socket: socket.to_string() });
    }
    match transport::bind(socket) {
        Ok(listener) => {
            let presence = Arc::new(Presence::new());
            let hosted = presence.clone();
            let socket_name = socket.to_string();
            std::thread::spawn(move || {
                if let Err(e) = serve(listener, hosted) {
                    eprintln!("tin: presence socket @{socket_name}: {e}");
                }
            });
            Ok(Handle::Local(presence))
        }
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => Ok(Handle::Remote { socket: socket.to_string() }),
        Err(e) => Err(format!("bind presence socket @{socket}: {e}")),
    }
}

pub fn serve(listener: UnixListener, presence: Arc<Presence>) -> std::io::Result<()> {
    let allowed = transport::allowed_uids();
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                eprintln!("tin presence: accept: {e}");
                continue;
            }
        };
        match transport::peer_uid(&stream) {
            Ok(uid) if allowed.contains(&uid) => {}
            Ok(uid) => {
                eprintln!("tin presence: refused connection from uid {uid}");
                continue;
            }
            Err(e) => {
                eprintln!("tin presence: peer uid: {e}");
                continue;
            }
        }
        stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
        stream.set_write_timeout(Some(Duration::from_secs(10))).ok();
        let presence = presence.clone();
        std::thread::spawn(move || {
            if let Err(e) = handle_conn(&presence, stream) {
                eprintln!("tin presence: connection: {e}");
            }
        });
    }
    Ok(())
}

fn handle_conn(presence: &Presence, stream: std::os::unix::net::UnixStream) -> std::io::Result<()> {
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(req) => dispatch(presence, &req),
            Err(e) => json!({ "ok": false, "error": format!("bad presence request: {e}") }),
        };
        let mut bytes = serde_json::to_vec(&reply).unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"encode\"}".to_vec());
        bytes.push(b'\n');
        writer.write_all(&bytes)?;
        writer.flush()?;
    }
}

fn dispatch(presence: &Presence, req: &Value) -> Value {
    let result = (|| -> Result<Value, String> {
        match req.get("op").and_then(Value::as_str) {
            Some("call") => {
                let tool = req.get("tool").and_then(Value::as_str).ok_or("call needs a tool name")?;
                let args = req.get("args").cloned().unwrap_or(json!({}));
                presence.call(tool, &args)
            }
            Some("state") => {
                let env: RenderEnv = match req.get("env") {
                    None | Some(Value::Null) => RenderEnv::default(),
                    Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("env: {e}"))?,
                };
                Ok(presence.render_state(env))
            }
            Some("event") => {
                let id = req.get("id").and_then(Value::as_str).ok_or("event needs an id")?;
                let action = req.get("action").and_then(Value::as_str).ok_or("event needs an action")?;
                let value = req.get("value").cloned().unwrap_or(Value::Null);
                presence.owner_event(id, action, value)
            }
            Some("ping") => Ok(json!({ "ok": true })),
            _ => Err("unknown presence op".into()),
        }
    })();
    match result {
        Ok(result) => json!({ "ok": true, "result": result }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

fn rpc(socket: &str, request: &Value, timeout: Duration) -> Result<Value, String> {
    let mut stream = transport::connect(socket).map_err(|e| format!("presence service unreachable on @{socket}: {e}"))?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
    let mut bytes = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    stream.write_all(&bytes).and_then(|()| stream.flush()).map_err(|e| format!("presence write: {e}"))?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).map_err(|e| format!("presence read: {e}"))?;
    if line.is_empty() {
        return Err("presence: connection closed without an answer".into());
    }
    let reply: Value = serde_json::from_str(&line).map_err(|e| format!("presence: bad answer: {e}"))?;
    if reply.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    } else {
        Err(reply.get("error").and_then(Value::as_str).unwrap_or("presence: failed without a message").to_string())
    }
}

fn unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn unix_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}
