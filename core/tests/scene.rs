//! Presence scene DSL (M4): schema/validator bounds, spring sampling, live palette/motion behavior and
//! two-tier render-plan snapshots.

use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use tin_core::presence::{Presence, RenderEnv};
use tin_core::scene;

fn show_scene(scene_arg: Value) -> Result<Value, String> {
    let p = Presence::new();
    p.show(&json!({ "intent": "scene", "scene": scene_arg }))
}

fn scene_plan(p: &Presence, id: &str, env: RenderEnv) -> Value {
    let state = p.render_state(env);
    let active = state["active"].as_array().unwrap();
    active.iter().find(|e| e["id"] == id).cloned().expect("active plan")
}

#[test]
fn scene_tool_requires_scene_and_lists_scene_intent() {
    let p = Presence::new();
    let err = p.show(&json!({ "intent": "scene" })).unwrap_err();
    assert!(err.contains("needs a scene object"), "{err}");
    let err = p.show(&json!({ "intent": "thinking", "scene": { "primitives": [] } })).unwrap_err();
    assert!(err.contains("only allowed with intent \"scene\""), "{err}");
    let shown = p
        .show(&json!({
            "intent": "scene",
            "scene": { "label": "Hi", "primitives": [{ "type": "circle", "at": [50, 50], "r": 10 }] }
        }))
        .unwrap();
    assert_eq!(shown["intent"], "scene");
    assert_eq!(shown["scene"], true);
    assert_eq!(shown["energy"], "ambient");
    let tools = Presence::tools();
    let show = tools.iter().find(|t| t["name"] == "presence__show").unwrap();
    let intents = show["inputSchema"]["properties"]["intent"]["enum"].as_array().unwrap();
    assert!(intents.iter().any(|i| i == "scene"));
}

#[test]
fn scene_validator_rejects_bad_fields_and_unknown_keys() {
    let circle = |extra: Value| {
        let mut c = json!({ "type": "circle", "at": [50, 50], "r": 10 });
        for (k, v) in extra.as_object().unwrap() {
            c[k] = v.clone();
        }
        json!({ "primitives": [c] })
    };
    let cases: Vec<(Value, &str)> = vec![
        (json!({ "primitives": [{ "type": "circle", "at": [50, 50], "r": 10 }], "nope": 1 }), "unknown key: nope"),
        (json!({ "version": 2, "primitives": [{ "type": "circle", "at": [50, 50], "r": 10 }] }), "version must be 1"),
        (json!({ "primitives": [] }), "1 to 24"),
        (json!({ "primitives": [{ "type": "blob" }] }), "not circle, rect, line or polyline"),
        (circle(json!({ "fill": "#ff0000" })), "not one of"),
        (circle(json!({ "constraint": "diagonal" })), "not one of"),
        (circle(json!({ "constraint": "center", "at": [55, 0] })), "resolves outside"),
        (circle(json!({ "r": 0 })), "r must be 1 to 50"),
        (circle(json!({ "opacity": 2 })), "opacity must be 0 to 1"),
        (circle(json!({ "stroke_width": 9 })), "stroke_width must be 0 to 8"),
        (
            json!({ "primitives": [{ "type": "line", "from": [0, 0], "to": [10, 10], "fill": "accent" }] }),
            "unknown key: fill",
        ),
        (
            circle(json!({ "animation": { "kind": "wobble", "tracks": [{ "prop": "opacity", "keys": [[0, 0], [1, 1]] }] } })),
            "not keyframes or spring",
        ),
        (
            circle(json!({ "animation": { "kind": "keyframes", "tracks": [{ "prop": "trim", "keys": [[0, 0], [1, 1]] }] } })),
            "trim is only allowed on polyline",
        ),
        (
            circle(json!({ "animation": { "kind": "keyframes", "tracks": [{ "prop": "opacity", "keys": [[0.5, 0], [0.5, 1]] }] } })),
            "strictly increase",
        ),
        (
            circle(json!({ "animation": { "kind": "keyframes", "tracks": [{ "prop": "opacity", "keys": [[0, 0], [1, 1.5]] }] } })),
            "opacity must be 0 to 1",
        ),
        (
            circle(json!({ "animation": { "kind": "keyframes", "tracks": [{ "prop": "opacity", "keys": [[0, 0]] }] } })),
            "2 to 8 keyframes",
        ),
        (
            circle(json!({ "animation": { "kind": "spring", "stiffness": 900, "tracks": [{ "prop": "scale", "from": 0.5, "to": 1 }] } })),
            "stiffness must be 1 to 500",
        ),
        (
            circle(json!({ "animation": { "kind": "keyframes", "duration_ms": 9000, "delay_ms": 2000, "tracks": [{ "prop": "opacity", "keys": [[0, 0], [1, 1]] }] } })),
            "delay_ms + duration_ms",
        ),
        (
            json!({ "constraints": { "fit": "stretch" }, "primitives": [{ "type": "circle", "at": [50, 50], "r": 10 }] }),
            "not contain or fill",
        ),
        (
            json!({ "constraints": { "safe_area": 30 }, "primitives": [{ "type": "circle", "at": [50, 50], "r": 10 }] }),
            "safe_area must be 0 to 20",
        ),
        (json!({ "label": "", "primitives": [{ "type": "circle", "at": [50, 50], "r": 10 }] }), "label must be 1 to 160"),
        (
            json!({ "primitives": [{"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}, {"type": "circle", "at": [50, 50], "r": 10}] }),
            "1 to 24",
        ),
    ];
    for (args, want) in cases {
        let err = show_scene(args).unwrap_err();
        assert!(err.contains(want), "expected {want:?} in {err:?}");
    }
}

#[test]
fn scene_bounds_accept_the_limits_and_bound_resources() {
    // 24 minimal primitives fit the byte cap and are accepted; 32 points, 4 tracks and 8 keys are accepted.
    let primitives: Vec<Value> = (0..scene::MAX_PRIMITIVES)
        .map(|i| json!({ "type": "circle", "at": [50, 50], "r": 10, "opacity": if i % 2 == 0 { json!(1) } else { json!(0.5) } }))
        .collect();
    show_scene(json!({ "primitives": primitives })).unwrap();

    let points: Vec<Value> = (0..scene::MAX_POINTS).map(|i| json!([10 + i % 80, 10 + (i * 7) % 80])).collect();
    let tracks = json!([
        { "prop": "opacity", "keys": [[0, 0], [0.1, 0.2], [0.2, 0.3], [0.4, 0.5], [0.6, 0.7], [0.8, 0.8], [0.9, 0.9], [1, 1]] },
        { "prop": "scale", "keys": [[0, 0.5], [1, 1]] },
        { "prop": "rotate", "keys": [[0, 0], [1, 90]] },
        { "prop": "translate_x", "keys": [[0, 0], [1, 10]] }
    ]);
    let spec = scene::parse(
        &json!({
            "duration_ms": 5000,
            "constraints": { "fit": "fill", "align": "top", "safe_area": 20 },
            "primitives": [{
                "type": "polyline",
                "points": points,
                "closed": true,
                "stroke": "fault",
                "stroke_width": 8,
                "animation": { "kind": "keyframes", "duration_ms": 5000, "delay_ms": 5000, "tracks": tracks }
            }]
        }),
        1200,
    )
    .unwrap();
    assert_eq!(spec.duration_ms, 10_000, "effective duration includes delay + animation");

    // Over-large bytes fail before anything else.
    let huge = json!({
        "primitives": (0..24).map(|_| json!({
            "type": "polyline",
            "points": (0..32).map(|i| json!([10 + i % 70, 10 + (i * 3) % 70])).collect::<Vec<_>>()
        })).collect::<Vec<_>>()
    });
    let err = show_scene(huge).unwrap_err();
    assert!(err.contains("at most 4096 bytes"), "{err}");

    // 33 points, 5 tracks or 9 keys fail.
    let too_many_points: Vec<Value> = (0..scene::MAX_POINTS + 1).map(|i| json!([10 + i % 80, 50])).collect();
    let err = show_scene(json!({ "primitives": [{ "type": "polyline", "points": too_many_points }] })).unwrap_err();
    assert!(err.contains("2 to 32 points"), "{err}");
    let err = show_scene(json!({
        "primitives": [{
            "type": "circle", "at": [50, 50], "r": 10,
            "animation": { "kind": "keyframes", "tracks": [
                { "prop": "opacity", "keys": [[0, 0], [1, 1]] },
                { "prop": "scale", "keys": [[0, 1], [1, 1]] },
                { "prop": "rotate", "keys": [[0, 0], [1, 0]] },
                { "prop": "translate_x", "keys": [[0, 0], [1, 0]] },
                { "prop": "translate_y", "keys": [[0, 0], [1, 0]] }
            ] }
        }]
    }))
    .unwrap_err();
    assert!(err.contains("1 to 4 tracks"), "{err}");
    let nine_keys = json!([[0, 0], [0.1, 0.1], [0.2, 0.2], [0.3, 0.3], [0.4, 0.4], [0.5, 0.5], [0.6, 0.6], [0.7, 0.7], [1, 1]]);
    let err = show_scene(json!({
        "primitives": [{ "type": "circle", "at": [50, 50], "r": 10, "animation": { "kind": "keyframes", "tracks": [{ "prop": "opacity", "keys": nine_keys }] } }]
    }))
    .unwrap_err();
    assert!(err.contains("2 to 8 keyframes"), "{err}");
}

#[test]
fn spring_animations_compile_to_bounded_keyframes_with_overshoot() {
    let spec = scene::parse(
        &json!({
            "primitives": [{
                "type": "circle", "at": [50, 50], "r": 10,
                "animation": {
                    "kind": "spring", "stiffness": 180, "damping": 8, "mass": 1,
                    "tracks": [{ "prop": "scale", "from": 0.2, "to": 1 }]
                }
            }]
        }),
        1200,
    )
    .unwrap();
    assert_eq!(spec.plan["primitives"][0]["animation"]["kind"], "keyframes");
    let keys = spec.plan["primitives"][0]["animation"]["tracks"][0]["keys"].as_array().unwrap();
    assert_eq!(keys.len(), scene::SPRING_SAMPLES);
    assert_eq!(keys[0], json!([0.0, 0.2]));
    assert_eq!(keys[15][0], 1.0);
    assert!((keys[15][1].as_f64().unwrap() - 1.0).abs() < 0.02, "{:?}", keys[15]);
    assert!(keys.iter().any(|k| k[1].as_f64().unwrap() > 1.0), "underdamped spring overshoots");
    assert!(keys.iter().all(|k| (0.1..=4.0).contains(&k[1].as_f64().unwrap())));

    // Opacity clamps at the property bounds even when a spring would overshoot.
    let spec = scene::parse(
        &json!({
            "primitives": [{
                "type": "circle", "at": [50, 50], "r": 10,
                "animation": {
                    "kind": "spring", "stiffness": 300, "damping": 4, "mass": 1,
                    "tracks": [{ "prop": "opacity", "from": 0, "to": 1 }]
                }
            }]
        }),
        1200,
    )
    .unwrap();
    let keys = spec.plan["primitives"][0]["animation"]["tracks"][0]["keys"].as_array().unwrap();
    assert!(keys.iter().all(|k| (0.0..=1.0).contains(&k[1].as_f64().unwrap())));
}

#[test]
fn scene_palette_tracks_dark_light_and_motion_environment_live() {
    let p = Presence::new();
    let shown = p
        .show(&json!({
            "intent": "scene",
            "scene": {
                "label": "Palette",
                "primitives": [{ "type": "circle", "at": [50, 50], "r": 12, "fill": "accent", "stroke": "ink" }]
            }
        }))
        .unwrap();
    let id = shown["id"].as_str().unwrap();
    let light = scene_plan(&p, id, RenderEnv::default());
    assert_eq!(light["scene"]["primitives"][0]["fill"], "#4B3FD8");
    assert_eq!(light["scene"]["primitives"][0]["stroke"], "#1E1A2E");
    assert_eq!(light["motion"]["animated"], true);

    let dark = scene_plan(&p, id, RenderEnv { dark: true, ..Default::default() });
    assert_eq!(dark["scene"]["primitives"][0]["fill"], "#F3F0FA");
    assert_eq!(dark["scene"]["primitives"][0]["stroke"], "#F3F0FA");

    let still = scene_plan(&p, id, RenderEnv { reduced_motion: true, ..Default::default() });
    assert_eq!(still["motion"]["animated"], false);
    assert_eq!(still["scene"]["primitives"][0]["fill"], "#4B3FD8", "reduced motion keeps the scene, freeze is renderer-side");
    assert!(still["scene"].is_object());

    // A prompt scene stays visible but static and silent under DND.
    let prompt = p
        .show(&json!({
            "intent": "scene",
            "scene": { "haptics": true, "label": "Pick", "primitives": [{ "type": "circle", "at": [50, 50], "r": 12 }] },
            "reply": true
        }))
        .unwrap();
    let prompt_id = prompt["id"].as_str().unwrap();
    let dnd = scene_plan(&p, prompt_id, RenderEnv { dnd: true, ..Default::default() });
    assert_eq!(dnd["visible"], true);
    assert_eq!(dnd["motion"]["animated"], false);
    assert_eq!(dnd["haptics"], false);
    assert_eq!(dnd["reply"]["actions"], json!(["tap", "voice"]));
}

fn tier1() -> Value {
    json!({
    "label": "Synced",
    "duration_ms": 1200,
    "primitives": [
        {
            "type": "circle", "at": [50, 50], "r": 18, "fill": "accent", "opacity": 0.9,
            "animation": {
                "kind": "keyframes", "duration_ms": 1200,
                "tracks": [
                    { "prop": "scale", "keys": [[0, 0.6], [0.5, 1.05], [1, 1]] },
                    { "prop": "opacity", "keys": [[0, 0], [0.4, 1]] }
                ]
            }
        },
        {
            "type": "polyline", "constraint": "bottom",
            "points": [[-18, -42], [-6, -50], [18, -68]],
            "stroke": "leave", "stroke_width": 2.5,
            "animation": {
                "kind": "keyframes", "duration_ms": 800, "easing": "ease_out",
                "tracks": [{ "prop": "trim", "keys": [[0, 0], [1, 1]] }]
            }
        }
    ]
    })
}

fn tier2() -> Value {
    json!({
    "version": 1,
    "label": "All systems go",
    "duration_ms": 2000,
    "loop": true,
    "haptics": true,
    "constraints": { "fit": "fill", "align": "top", "safe_area": 8 },
    "primitives": [
        {
            "type": "circle", "constraint": "center", "at": [0, 0], "r": 30,
            "fill": "surface", "stroke": "next", "stroke_width": 1.5,
            "animation": {
                "kind": "spring", "stiffness": 180, "damping": 12, "mass": 1,
                "tracks": [{ "prop": "scale", "from": 0.2, "to": 1 }]
            }
        },
        {
            "type": "circle", "constraint": "center", "at": [0, 0], "r": 12, "fill": "accent",
            "animation": {
                "kind": "keyframes", "easing": "ease_in_out",
                "tracks": [
                    { "prop": "opacity", "keys": [[0, 0.2], [0.5, 1], [1, 0.2]] },
                    { "prop": "scale", "keys": [[0, 0.8], [0.5, 1.15], [1, 0.8]] },
                    { "prop": "rotate", "keys": [[0, -30], [1, 30]] }
                ]
            }
        },
        {
            "type": "rect", "constraint": "top", "at": [0, 18], "size": [46, 10], "radius": 5, "fill": "edge",
            "animation": {
                "kind": "keyframes", "easing": "ease_out", "delay_ms": 120, "duration_ms": 600, "loop": false,
                "tracks": [{ "prop": "translate_x", "keys": [[0, -12], [1, 0]] }]
            }
        },
        {
            "type": "line", "constraint": "bottom", "from": [-30, -20], "to": [30, -20],
            "stroke": "muted", "stroke_width": 1.5,
            "animation": { "kind": "keyframes", "tracks": [{ "prop": "opacity", "keys": [[0, 0], [1, 1]] }] }
        },
        {
            "type": "polyline", "constraint": "center", "points": [[-26, 2], [-8, 18], [28, -18]],
            "stroke": "leave", "stroke_width": 3,
            "animation": {
                "kind": "keyframes", "delay_ms": 200, "duration_ms": 700, "easing": "ease_out",
                "tracks": [{ "prop": "trim", "keys": [[0, 0], [1, 1]] }]
            }
        },
        {
            "type": "circle", "constraint": "bottom_right", "at": [-12, -10], "r": 5,
            "fill": "needs", "stroke": "none",
            "animation": {
                "kind": "keyframes",
                "tracks": [
                    { "prop": "translate_y", "keys": [[0, 0], [0.5, -6], [1, 0]] },
                    { "prop": "scale", "keys": [[0, 1], [0.5, 1.2], [1, 1]] }
                ]
            }
        }
    ]
    })
}

fn snapshot_value(args: Value, env: RenderEnv) -> Value {
    let p = Presence::new();
    let shown = p.show(&args).unwrap();
    let plan = scene_plan(&p, shown["id"].as_str().unwrap(), env);
    json!({
        "label": plan["text"],
        "energy": plan["energy"],
        "shape": plan["shape"],
        "accent": plan["accent"],
        "colors": plan["colors"],
        "motion": plan["motion"],
        "haptics": plan["haptics"],
        "reply": plan["reply"],
        "scene": plan["scene"],
    })
}

fn check_snapshot(name: &str, actual: &Value) {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests");
    path.push("snapshots");
    path.push(format!("{name}.json"));
    let text = format!("{}\n", serde_json::to_string_pretty(actual).unwrap());
    if std::env::var_os("UPDATE_SCENE_SNAPSHOTS").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &text).unwrap();
    }
    let expected = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read snapshot {}: {e}; run with UPDATE_SCENE_SNAPSHOTS=1", path.display()));
    assert_eq!(text, expected, "snapshot {name} changed (inspect, then UPDATE_SCENE_SNAPSHOTS=1)");
}

#[test]
fn scene_snapshot_tier1_simple_keyframes_light() {
    let value = snapshot_value(json!({ "intent": "scene", "scene": tier1() }), RenderEnv::default());
    assert_eq!(value["motion"]["animated"], true);
    assert_eq!(value["shape"], "scene");
    check_snapshot("presence-scene-tier1", &value);
}

#[test]
fn scene_snapshot_tier2_complex_springs_constraints_dark() {
    let value = snapshot_value(
        json!({ "intent": "scene", "scene": tier2(), "reply": true }),
        RenderEnv { dark: true, ..Default::default() },
    );
    assert_eq!(value["energy"], "prompt");
    assert_eq!(value["motion"]["loop"], true);
    assert_eq!(value["haptics"], true);
    assert_eq!(value["scene"]["constraints"]["fit"], "fill");
    assert_eq!(value["scene"]["constraints"]["align"], "top");
    assert_eq!(value["scene"]["primitives"].as_array().unwrap().len(), 6);
    check_snapshot("presence-scene-tier2", &value);
}
