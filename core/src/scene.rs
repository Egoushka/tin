//! Presence scene DSL (M4): a small declarative vector scene compiled into a bounded renderer plan.
//!
//! A scene is a fixed logical 100×100 canvas of flat vector primitives (`circle`, `rect`, `line`,
//! `polyline`), Living Bento palette tokens instead of arbitrary colors, optional per-primitive
//! constraints that anchor coordinates to the canvas, and keyframe or spring animations over a small
//! set of transform/opacity/trim properties. There is no scripting or arbitrary code: validation
//! bounds every count, duration and value before the renderer ever sees a scene, and springs are
//! sampled here into finite keyframes. Color tokens are left unresolved for the renderer plan so
//! light/dark stays live.

use serde_json::{Map, Value, json};

pub const MAX_SCENE_BYTES: usize = 4096;
pub const MAX_PRIMITIVES: usize = 24;
pub const MAX_POINTS: usize = 32;
pub const MAX_TRACKS: usize = 4;
pub const MAX_KEYS: usize = 8;
pub const SPRING_SAMPLES: usize = 16;
pub const MAX_DURATION_MS: u64 = 10_000;
const MAX_DELAY_MS: u64 = 5_000;

const COLORS: &[&str] = &["none", "accent", "ink", "muted", "surface", "edge", "needs", "leave", "next", "fault"];
const ANCHORS: &[&str] =
    &["canvas", "center", "top", "bottom", "left", "right", "top_left", "top_right", "bottom_left", "bottom_right"];
const FITS: &[&str] = &["contain", "fill"];
const ALIGNS: &[&str] = &["center", "top", "bottom", "left", "right"];
const EASINGS: &[&str] = &["linear", "ease_in", "ease_out", "ease_in_out", "step_end"];
const PROPS: &[(&str, f64, f64)] = &[
    ("opacity", 0.0, 1.0),
    ("scale", 0.1, 4.0),
    ("rotate", -360.0, 360.0),
    ("translate_x", -100.0, 100.0),
    ("translate_y", -100.0, 100.0),
    ("trim", 0.0, 1.0),
];

/// A validated scene ready for the Presence entry, plus the fields that feed the entry itself.
pub struct SceneSpec {
    pub duration_ms: u64,
    pub looped: bool,
    pub haptics: bool,
    pub label: Option<String>,
    /// Canonical compiled scene with palette tokens (`fill`/`stroke`) still unresolved.
    pub plan: Value,
}

/// Resolve a compiled scene's palette tokens for a render environment into a per-frame render plan.
pub fn resolve_colors(plan: &Value, resolve: &dyn Fn(&str) -> &'static str) -> Value {
    let mut plan = plan.clone();
    if let Some(primitives) = plan.get_mut("primitives").and_then(Value::as_array_mut) {
        for primitive in primitives {
            if let Some(obj) = primitive.as_object_mut() {
                for key in ["fill", "stroke"] {
                    if let Some(Value::String(token)) = obj.get(key).cloned() {
                        obj.insert(key.to_string(), Value::String(resolve(&token).to_string()));
                    }
                }
            }
        }
    }
    plan
}

/// Validate and compile a `scene` argument. `default_duration_ms` is used when the scene omits its
/// own duration (the caller's template-like default).
pub fn parse(v: &Value, default_duration_ms: u64) -> Result<SceneSpec, String> {
    let bytes = serde_json::to_vec(v).map_err(|e| format!("scene: {e}"))?;
    if bytes.len() > MAX_SCENE_BYTES {
        return Err(format!("scene: at most {MAX_SCENE_BYTES} bytes"));
    }
    let m = v.as_object().ok_or("scene must be an object")?;
    check_keys(m, &["version", "label", "duration_ms", "loop", "haptics", "constraints", "primitives"], "scene")?;
    match m.get("version") {
        None | Some(Value::Null) => {}
        Some(v) if v.as_u64() == Some(1) => {}
        Some(_) => return Err("scene version must be 1".into()),
    }
    let label = match m.get("label") {
        None | Some(Value::Null) => None,
        Some(v) => Some(scene_label(v)?),
    };
    let mut duration_ms = match m.get("duration_ms") {
        None | Some(Value::Null) => default_duration_ms.clamp(100, MAX_DURATION_MS),
        Some(v) => duration_ms_value(v, "scene duration_ms")?,
    };
    let looped = optional_bool(m, "loop", false, "scene loop")?;
    let haptics = optional_bool(m, "haptics", false, "scene haptics")?;
    let constraints = match m.get("constraints") {
        None | Some(Value::Null) => parse_constraints(&json!({}))?,
        Some(v) => parse_constraints(v)?,
    };
    let primitives_v = m.get("primitives").ok_or("scene needs a primitives array")?;
    let primitives_arr = primitives_v.as_array().ok_or("scene primitives must be an array")?;
    if primitives_arr.is_empty() || primitives_arr.len() > MAX_PRIMITIVES {
        return Err(format!("scene primitives: 1 to {MAX_PRIMITIVES} are required"));
    }
    let mut primitives = Vec::with_capacity(primitives_arr.len());
    let mut longest = 0u64;
    for (i, raw) in primitives_arr.iter().enumerate() {
        let (primitive, anim_end) = parse_primitive(raw, i, duration_ms)?;
        longest = longest.max(anim_end);
        primitives.push(primitive);
    }
    // The scene's cycle is long enough for every primitive's animation to finish once.
    duration_ms = duration_ms.max(longest);
    let plan = json!({
        "version": 1,
        "constraints": constraints,
        "duration_ms": duration_ms,
        "loop": looped,
        "primitives": primitives,
    });
    Ok(SceneSpec { duration_ms, looped, haptics, label, plan })
}

fn parse_primitive(v: &Value, idx: usize, scene_duration: u64) -> Result<(Value, u64), String> {
    let m = v.as_object().ok_or_else(|| format!("primitives[{idx}] must be an object"))?;
    let kind = match m.get("type") {
        Some(Value::String(s)) => s.as_str(),
        _ => return Err(format!("primitives[{idx}].type is required (circle, rect, line or polyline)")),
    };
    let ctx = format!("primitives[{idx}]");
    let keys: &[&str] = match kind {
        "circle" => &["type", "constraint", "at", "r", "fill", "stroke", "stroke_width", "opacity", "animation"],
        "rect" => &[
            "type",
            "constraint",
            "at",
            "size",
            "radius",
            "fill",
            "stroke",
            "stroke_width",
            "opacity",
            "animation",
        ],
        "line" => &["type", "constraint", "from", "to", "stroke", "stroke_width", "opacity", "animation"],
        "polyline" => &[
            "type",
            "constraint",
            "points",
            "closed",
            "stroke",
            "stroke_width",
            "opacity",
            "animation",
        ],
        other => return Err(format!("{ctx}.type: {other} is not circle, rect, line or polyline")),
    };
    check_keys(m, keys, &ctx)?;
    let anchor = match m.get("constraint") {
        None | Some(Value::Null) => "canvas",
        Some(Value::String(s)) if ANCHORS.contains(&s.as_str()) => s.as_str(),
        Some(Value::String(s)) => return Err(format!("{ctx}.constraint: {s} is not one of {}", ANCHORS.join(", "))),
        Some(_) => return Err(format!("{ctx}.constraint must be an anchor string")),
    };
    let (ax, ay) = anchor_origin(anchor);
    let opacity = optional_opacity(m, "opacity", 1.0, &ctx)?;
    let stroke_width = match m.get("stroke_width") {
        None | Some(Value::Null) => 1.0,
        Some(v) => {
            let n = number(v, &format!("{ctx}.stroke_width"))?;
            if !(0.0..=8.0).contains(&n) {
                return Err(format!("{ctx}.stroke_width must be 0 to 8"));
            }
            round4(n)
        }
    };
    let default_fill = if matches!(kind, "circle" | "rect") { "accent" } else { "none" };
    let fill = optional_color(m, "fill", default_fill, &ctx)?;
    let stroke = optional_color(m, "stroke", if matches!(kind, "circle" | "rect") { "none" } else { "accent" }, &ctx)?;
    if !matches!(kind, "circle" | "rect") && fill != "none" {
        return Err(format!("{ctx}.fill is only allowed on circle and rect"));
    }
    let mut out = Map::new();
    out.insert("type".into(), json!(kind));
    match kind {
        "circle" => {
            let at = resolved_point(m.get("at").ok_or_else(|| format!("{ctx}.at is required"))?, ax, ay, &format!("{ctx}.at"))?;
            let r = number(m.get("r").ok_or_else(|| format!("{ctx}.r is required"))?, &format!("{ctx}.r"))?;
            if !(1.0..=50.0).contains(&r) {
                return Err(format!("{ctx}.r must be 1 to 50"));
            }
            out.insert("at".into(), point_json(at));
            out.insert("r".into(), json!(round4(r)));
        }
        "rect" => {
            let at = resolved_point(m.get("at").ok_or_else(|| format!("{ctx}.at is required"))?, ax, ay, &format!("{ctx}.at"))?;
            let size = size_of(m.get("size").ok_or_else(|| format!("{ctx}.size is required"))?, &format!("{ctx}.size"))?;
            let radius = match m.get("radius") {
                None | Some(Value::Null) => 0.0,
                Some(v) => {
                    let n = number(v, &format!("{ctx}.radius"))?;
                    if !(0.0..=50.0).contains(&n) {
                        return Err(format!("{ctx}.radius must be 0 to 50"));
                    }
                    round4(n)
                }
            };
            out.insert("at".into(), point_json(at));
            out.insert("size".into(), json!([size.0, size.1]));
            out.insert("radius".into(), json!(radius));
        }
        "line" => {
            let from = resolved_point(m.get("from").ok_or_else(|| format!("{ctx}.from is required"))?, ax, ay, &format!("{ctx}.from"))?;
            let to = resolved_point(m.get("to").ok_or_else(|| format!("{ctx}.to is required"))?, ax, ay, &format!("{ctx}.to"))?;
            out.insert("from".into(), point_json(from));
            out.insert("to".into(), point_json(to));
        }
        "polyline" => {
            let raw = m.get("points").ok_or_else(|| format!("{ctx}.points is required"))?;
            let arr = raw.as_array().ok_or_else(|| format!("{ctx}.points must be an array of [x, y] pairs"))?;
            if arr.len() < 2 || arr.len() > MAX_POINTS {
                return Err(format!("{ctx}.points: 2 to {MAX_POINTS} points are required"));
            }
            let mut pts = Vec::with_capacity(arr.len());
            for (j, p) in arr.iter().enumerate() {
                let resolved = resolved_point(p, ax, ay, &format!("{ctx}.points[{j}]"))?;
                pts.push(point_json(resolved));
            }
            let closed = optional_bool(m, "closed", false, &format!("{ctx}.closed"))?;
            out.insert("points".into(), Value::Array(pts));
            out.insert("closed".into(), json!(closed));
        }
        _ => unreachable!(),
    }
    out.insert("fill".into(), json!(fill));
    out.insert("stroke".into(), json!(stroke));
    out.insert("stroke_width".into(), json!(stroke_width));
    out.insert("opacity".into(), json!(opacity));
    let mut anim_end = 0;
    if let Some(a) = m.get("animation").filter(|v| !v.is_null()) {
        let (plan, total) = parse_animation(a, kind, idx, scene_duration)?;
        anim_end = total;
        out.insert("animation".into(), plan);
    }
    Ok((Value::Object(out), anim_end))
}

fn parse_animation(v: &Value, primitive: &str, idx: usize, scene_duration: u64) -> Result<(Value, u64), String> {
    let ctx = format!("primitives[{idx}].animation");
    let m = v.as_object().ok_or_else(|| format!("{ctx} must be an object"))?;
    let kind = match m.get("kind") {
        Some(Value::String(s)) if s == "keyframes" || s == "spring" => s.as_str(),
        Some(Value::String(s)) => return Err(format!("{ctx}.kind: {s} is not keyframes or spring")),
        _ => return Err(format!("{ctx}.kind must be \"keyframes\" or \"spring\"")),
    };
    let keys: &[&str] = if kind == "keyframes" {
        &["kind", "duration_ms", "delay_ms", "loop", "easing", "tracks"]
    } else {
        &["kind", "duration_ms", "delay_ms", "loop", "stiffness", "damping", "mass", "tracks"]
    };
    check_keys(m, keys, &ctx)?;
    let duration_ms = match m.get("duration_ms") {
        None | Some(Value::Null) => scene_duration.clamp(100, MAX_DURATION_MS),
        Some(v) => duration_ms_value(v, &format!("{ctx}.duration_ms"))?,
    };
    let delay_ms = match m.get("delay_ms") {
        None | Some(Value::Null) => 0,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| format!("{ctx}.delay_ms must be an integer from 0 to {MAX_DELAY_MS}"))?;
            if n > MAX_DELAY_MS {
                return Err(format!("{ctx}.delay_ms must be 0 to {MAX_DELAY_MS}"));
            }
            n
        }
    };
    if duration_ms + delay_ms > MAX_DURATION_MS {
        return Err(format!("{ctx}: delay_ms + duration_ms must be at most {MAX_DURATION_MS}"));
    }
    let looped = optional_bool(m, "loop", true, &format!("{ctx}.loop"))?;
    let tracks_v = m.get("tracks").ok_or_else(|| format!("{ctx}.tracks is required"))?;
    let tracks_arr = tracks_v.as_array().ok_or_else(|| format!("{ctx}.tracks must be an array"))?;
    if tracks_arr.is_empty() || tracks_arr.len() > MAX_TRACKS {
        return Err(format!("{ctx}.tracks: 1 to {MAX_TRACKS} tracks are required"));
    }
    let easing = if kind == "keyframes" {
        match m.get("easing") {
            None | Some(Value::Null) => "linear",
            Some(Value::String(s)) if EASINGS.contains(&s.as_str()) => s.as_str(),
            Some(Value::String(s)) => return Err(format!("{ctx}.easing: {s} is not one of {}", EASINGS.join(", "))),
            Some(_) => return Err(format!("{ctx}.easing must be a string")),
        }
    } else {
        "linear"
    };
    let (stiffness, damping, mass) = if kind == "spring" {
        let stiffness = optional_number(m, "stiffness", 120.0, 1.0, 500.0, &format!("{ctx}.stiffness"))?;
        let damping = optional_number(m, "damping", 14.0, 0.0, 100.0, &format!("{ctx}.damping"))?;
        let mass = optional_number(m, "mass", 1.0, 0.1, 10.0, &format!("{ctx}.mass"))?;
        (stiffness, damping, mass)
    } else {
        (0.0, 0.0, 0.0)
    };
    let mut props = Vec::with_capacity(tracks_arr.len());
    let mut seen: Vec<&str> = Vec::new();
    let mut tracks = Vec::with_capacity(tracks_arr.len());
    for (j, raw) in tracks_arr.iter().enumerate() {
        let tctx = format!("{ctx}.tracks[{j}]");
        let tm = raw.as_object().ok_or_else(|| format!("{tctx} must be an object"))?;
        let tkeys: &[&str] = if kind == "keyframes" { &["prop", "keys"] } else { &["prop", "from", "to"] };
        check_keys(tm, tkeys, &tctx)?;
        let prop = match tm.get("prop") {
            Some(Value::String(s)) => s.as_str(),
            _ => return Err(format!("{tctx}.prop is required")),
        };
        let (_, min, max) =
            *PROPS.iter().find(|(p, _, _)| *p == prop).ok_or_else(|| {
                format!("{tctx}.prop: {prop} is not one of {}", PROPS.iter().map(|p| p.0).collect::<Vec<_>>().join(", "))
            })?;
        if prop == "trim" && primitive != "polyline" {
            return Err(format!("{tctx}.prop: trim is only allowed on polyline"));
        }
        if seen.contains(&prop) {
            return Err(format!("{tctx}.prop: {prop} is listed twice"));
        }
        seen.push(prop);
        props.push(prop.to_string());
        match kind {
            "keyframes" => {
                let raw_keys = tm
                    .get("keys")
                    .and_then(Value::as_array)
                    .ok_or_else(|| format!("{tctx}.keys must be an array of [at, value] pairs"))?;
                if raw_keys.len() < 2 || raw_keys.len() > MAX_KEYS {
                    return Err(format!("{tctx}.keys: 2 to {MAX_KEYS} keyframes are required"));
                }
                let mut keys_out = Vec::with_capacity(raw_keys.len());
                let mut last_at: Option<f64> = None;
                for (k, kv) in raw_keys.iter().enumerate() {
                    let pair = kv
                        .as_array()
                        .filter(|a| a.len() == 2)
                        .ok_or_else(|| format!("{tctx}.keys[{k}] must be [at, value]"))?;
                    let at = number(&pair[0], &format!("{tctx}.keys[{k}][0]"))?;
                    if !(0.0..=1.0).contains(&at) {
                        return Err(format!("{tctx}.keys[{k}][0]: at must be 0 to 1"));
                    }
                    if last_at.is_some_and(|prev| at <= prev) {
                        return Err(format!("{tctx}.keys: at times must strictly increase"));
                    }
                    let value = prop_value(&pair[1], min, max, prop, &format!("{tctx}.keys[{k}][1]"))?;
                    last_at = Some(at);
                    keys_out.push(json!([round4(at), value]));
                }
                tracks.push(json!({ "prop": prop, "keys": keys_out }));
            }
            _ => {
                let from = prop_value(tm.get("from").ok_or_else(|| format!("{tctx}.from is required"))?, min, max, prop, &format!("{tctx}.from"))?;
                let to = prop_value(tm.get("to").ok_or_else(|| format!("{tctx}.to is required"))?, min, max, prop, &format!("{tctx}.to"))?;
                let mut keys_out = Vec::with_capacity(SPRING_SAMPLES);
                for s in 0..SPRING_SAMPLES {
                    let t = s as f64 / (SPRING_SAMPLES - 1) as f64;
                    let progress = spring_progress(t, stiffness, damping, mass);
                    let raw_value = from + (to - from) * progress;
                    let value = round4(raw_value.clamp(min, max));
                    keys_out.push(json!([round4(t), value]));
                }
                tracks.push(json!({ "prop": prop, "keys": keys_out }));
            }
        }
    }
    let plan = json!({
        "kind": "keyframes",
        "duration_ms": duration_ms,
        "delay_ms": delay_ms,
        "loop": looped,
        "easing": easing,
        "tracks": tracks,
    });
    Ok((plan, duration_ms + delay_ms))
}

fn spring_progress(t: f64, stiffness: f64, damping: f64, mass: f64) -> f64 {
    let omega0 = (stiffness / mass).sqrt();
    let zeta = damping / (2.0 * (stiffness * mass).sqrt());
    let x = if zeta < 0.9999 {
        let omega_d = omega0 * (1.0 - zeta * zeta).sqrt();
        let decay = (-zeta * omega0 * t).exp();
        -decay * ((omega_d * t).cos() + (zeta * omega0 / omega_d) * (omega_d * t).sin())
    } else if zeta <= 1.0001 {
        -(1.0 + omega0 * t) * (-omega0 * t).exp()
    } else {
        let s = (zeta * zeta - 1.0).sqrt();
        let r1 = -omega0 * (zeta - s);
        let r2 = -omega0 * (zeta + s);
        let a = r2 / (r1 - r2);
        let b = -1.0 - a;
        a * (r1 * t).exp() + b * (r2 * t).exp()
    };
    1.0 + x
}

fn parse_constraints(v: &Value) -> Result<Value, String> {
    let m = v.as_object().ok_or("scene constraints must be an object")?;
    check_keys(m, &["fit", "align", "safe_area"], "scene constraints")?;
    let fit = match m.get("fit") {
        None | Some(Value::Null) => "contain",
        Some(Value::String(s)) if FITS.contains(&s.as_str()) => s.as_str(),
        Some(Value::String(s)) => return Err(format!("scene constraints.fit: {s} is not contain or fill")),
        Some(_) => return Err("scene constraints.fit must be a string".into()),
    };
    let align = match m.get("align") {
        None | Some(Value::Null) => "center",
        Some(Value::String(s)) if ALIGNS.contains(&s.as_str()) => s.as_str(),
        Some(Value::String(s)) => return Err(format!("scene constraints.align: {s} is not one of {}", ALIGNS.join(", "))),
        Some(_) => return Err("scene constraints.align must be a string".into()),
    };
    let safe_area = match m.get("safe_area") {
        None | Some(Value::Null) => 6.0,
        Some(v) => {
            let n = number(v, "scene constraints.safe_area")?;
            if !(0.0..=20.0).contains(&n) {
                return Err("scene constraints.safe_area must be 0 to 20".into());
            }
            round4(n)
        }
    };
    Ok(json!({ "fit": fit, "align": align, "safe_area": safe_area }))
}

fn anchor_origin(anchor: &str) -> (f64, f64) {
    match anchor {
        "top" => (50.0, 0.0),
        "top_right" => (100.0, 0.0),
        "left" => (0.0, 50.0),
        "center" => (50.0, 50.0),
        "right" => (100.0, 50.0),
        "bottom" => (50.0, 100.0),
        "bottom_left" => (0.0, 100.0),
        "bottom_right" => (100.0, 100.0),
        _ => (0.0, 0.0),
    }
}

fn resolved_point(v: &Value, ax: f64, ay: f64, what: &str) -> Result<(f64, f64), String> {
    let a = v.as_array().filter(|a| a.len() == 2).ok_or_else(|| format!("{what} must be [x, y]"))?;
    let x = number(&a[0], &format!("{what}[0]"))?;
    let y = number(&a[1], &format!("{what}[1]"))?;
    if !(-100.0..=100.0).contains(&x) || !(-100.0..=100.0).contains(&y) {
        return Err(format!("{what} coordinates must be -100 to 100"));
    }
    let (rx, ry) = (x + ax, y + ay);
    if !(0.0..=100.0).contains(&rx) || !(0.0..=100.0).contains(&ry) {
        return Err(format!("{what} resolves outside the 100 x 100 canvas"));
    }
    Ok((round4(rx), round4(ry)))
}

fn size_of(v: &Value, what: &str) -> Result<(f64, f64), String> {
    let a = v.as_array().filter(|a| a.len() == 2).ok_or_else(|| format!("{what} must be [width, height]"))?;
    let w = number(&a[0], &format!("{what}[0]"))?;
    let h = number(&a[1], &format!("{what}[1]"))?;
    if !(1.0..=100.0).contains(&w) || !(1.0..=100.0).contains(&h) {
        return Err(format!("{what} must be 1 to 100"));
    }
    Ok((round4(w), round4(h)))
}

fn scene_label(v: &Value) -> Result<String, String> {
    let s = v.as_str().ok_or("scene label must be a string")?;
    let n = s.chars().count();
    if n == 0 || n > 160 || s.chars().any(|c| c.is_control()) {
        return Err("scene label must be 1 to 160 characters without control characters".into());
    }
    Ok(s.to_string())
}

fn optional_color(m: &Map<String, Value>, key: &str, default: &'static str, ctx: &str) -> Result<String, String> {
    match m.get(key) {
        None | Some(Value::Null) => Ok(default.to_string()),
        Some(Value::String(s)) if COLORS.contains(&s.as_str()) => Ok(s.clone()),
        Some(Value::String(s)) => Err(format!("{ctx}.{key}: {s} is not one of {}", COLORS.join(", "))),
        Some(_) => Err(format!("{ctx}.{key} must be a color token")),
    }
}

fn optional_opacity(m: &Map<String, Value>, key: &str, default: f64, ctx: &str) -> Result<f64, String> {
    match m.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let n = number(v, &format!("{ctx}.{key}"))?;
            if !(0.0..=1.0).contains(&n) {
                return Err(format!("{ctx}.{key} must be 0 to 1"));
            }
            Ok(round4(n))
        }
    }
}

fn optional_bool(m: &Map<String, Value>, key: &str, default: bool, ctx: &str) -> Result<bool, String> {
    match m.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("{ctx} must be a boolean")),
    }
}

fn optional_number(
    m: &Map<String, Value>,
    key: &str,
    default: f64,
    min: f64,
    max: f64,
    ctx: &str,
) -> Result<f64, String> {
    match m.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let n = number(v, ctx)?;
            if !(min..=max).contains(&n) {
                return Err(format!("{ctx} must be {min} to {max}"));
            }
            Ok(n)
        }
    }
}

fn duration_ms_value(v: &Value, what: &str) -> Result<u64, String> {
    let n = v.as_u64().ok_or_else(|| format!("{what} must be an integer from 100 to {MAX_DURATION_MS}"))?;
    if !(100..=MAX_DURATION_MS).contains(&n) {
        return Err(format!("{what} must be 100 to {MAX_DURATION_MS}"));
    }
    Ok(n)
}

fn prop_value(v: &Value, min: f64, max: f64, prop: &str, what: &str) -> Result<f64, String> {
    let n = number(v, what)?;
    if !(min..=max).contains(&n) {
        return Err(format!("{what}: {prop} must be {min} to {max}"));
    }
    Ok(round4(n))
}

fn number(v: &Value, what: &str) -> Result<f64, String> {
    let n = v.as_f64().ok_or_else(|| format!("{what} must be a number"))?;
    if !n.is_finite() {
        return Err(format!("{what} must be finite"));
    }
    Ok(n)
}

fn point_json((x, y): (f64, f64)) -> Value {
    json!([x, y])
}

fn round4(n: f64) -> f64 {
    let r = (n * 10_000.0).round() / 10_000.0;
    if r == 0.0 { 0.0 } else { r }
}

fn check_keys(m: &Map<String, Value>, allowed: &[&str], ctx: &str) -> Result<(), String> {
    if let Some(k) = m.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("{ctx}: unknown key: {k}"));
    }
    Ok(())
}
