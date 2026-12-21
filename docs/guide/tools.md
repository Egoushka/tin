---
title: "Tools"
description: "The tools tin serves: its own helpers, the Android and macOS system tools, speech and Presence tools, and how app functions are named."
order: 21
section: "Reference"
---

Which of these an agent sees depends on the policy. `tin list --all` prints them all with the verdict for your policy. Every tool name below is defined in [core/src/system.rs](../../core/src/system.rs), [core/src/macos.rs](../../core/src/macos.rs), [core/src/speech.rs](../../core/src/speech.rs), [core/src/presence.rs](../../core/src/presence.rs) or [core/src/mcp.rs](../../core/src/mcp.rs).

## Helpers

| Tool | What it does |
|---|---|
| `tin__doctor` | Reports whether the policy was found, how many tools it lets through, whether the approvals server is configured and reachable, and what is wrong. Reads no device data. |
| `approval__wait` | Takes a `ticket` and keeps waiting for the owner's decision on a held call. Listed only when the approvals gate is on and a held tool exists. |
| `lease__request` | Hub only: asks once for a short control lease over named write tools on one device. |
| `lease__revoke` | Hub only: stops one active control lease immediately. |
| `phone__*` / `mac__*` | Hub tools: each connected device's policy-filtered tools, namespaced by device. |

## Android system tools

Name them in the policy as `package = "system"` and the verb.

| Verb | Kind | What it does |
|---|---|---|
| `notifications` | read | Active notifications. Banking apps are left out and counted. One-time codes are masked. |
| `usage` | read | Foreground time and last use per app, most used first. |
| `foreground_app` | read | The app and activity on screen. |
| `screen_text` | read | Text on screen from a `uiautomator` dump. Refused while a banking app is in front. |
| `screen_marks` | read | A screenshot with numbered boxes over tappable things. Same banking refusal. |
| `battery` | read | Level, status, plug, temperature, health, voltage. |
| `connectivity` | read | Default network, every network's transports, airplane mode. |
| `tap` | write | Tap at x, y in pixels. |
| `tap_mark` | write | Tap a numbered box from `screen_marks`. |
| `swipe` | write | Swipe from x1, y1 to x2, y2 over `ms` milliseconds. |
| `type_text` | write | Type ASCII text into the focused field. |
| `key` | write | Press a key such as `KEYCODE_HOME`. |
| `launch` | write | Open an app by package name. Banking apps are refused. |
| `settings_put` | write | Set a value in the `system`, `secure` or `global` settings namespace. |

A write verb is held until you tap Run in the approvals app.

## macOS system tools

| Verb | Kind | What it does |
|---|---|---|
| `memory` | read | RAM, memory pressure, swap, page classes. |
| `processes` | read | Processes with the most resident memory. |
| `stale_processes` | read | Leftover build and test processes. Above a swap threshold it proposes `system__kill` calls. |
| `launch_agents` | read | launchd jobs in this login session. |
| `kill` | write | Send TERM, INT or KILL. It checks the process start time, so a reused pid is never killed. |
| `quit_app` | write | Ask an app to quit by bundle id. |
| `unload_agent` | write | Unload a launchd agent of this user. Never an Apple agent. |
| `clipboard_get` | read | Read the Mac clipboard as plain text (empty when it holds no text). |
| `clipboard_set` | write | Put plain text on the Mac clipboard (up to 100,000 characters). |

## Speech tools

Listed only with `[speech] enabled = true`.

| Tool | What it does |
|---|---|
| `speech__transcribe` | Records until the speaker stops, or `seconds` (1 to 60, default 8) pass, and returns the text. |
| `speech__push_to_talk` | Returns what the owner said with the push-to-talk button. Pass `since_id` to get only newer ones. |

## Presence tools

Listed only with `[presence] enabled = true`. Presence is a typed channel to the phone: the app renders the plan
with the Living Bento palette and respects reduced motion, Do Not Disturb and dark/light live. Prompts hold until
the owner answers.

| Tool | What it does |
|---|---|
| `presence__show` | Show a preset (`thinking`, `listening`, `done`, `needs_you`, `wait`, `celebrate`, `error`), a small template (`shape`, `text`, `accent`, `duration_ms`, `loop`, `haptics`), or a declarative scene (`intent: "scene"`). `energy` is `ambient`, `signal` or `prompt`; `reply` adds tap/voice/choose actions. |
| `presence__update` | Change the `data`, `text` or `lifetime` of an active presence by `id`. |
| `presence__dismiss` | Dismiss one presence by `id`, or every active presence when `id` is omitted or `"*"`. |
| `presence__events` | Read the bounded event log (`shown`, `updated`, `answered`, `dismissed`, `expired`) newer than `since`. |
| `presence__wait` | Wait for a prompt's owner answer and return `{action, value}`, or `dismissed`/`expired`/`pending`. |

Through the hub the tools are namespaced like other device tools (`phone__presence__show`); the hub policy must
allow them, and writes (`show`/`update`/`dismiss`) need an approval or a control lease. Owner answers never come
from MCP: the app sends events over the local `@tin-presence` state host through the Shizuku bridge.

A scene (`scene`: object, only with `intent: "scene"`) is a fixed 100×100 logical canvas of 1–24 flat vector
primitives (`circle`, `rect`, `line`, `polyline`) using Living Bento palette tokens instead of colors (resolved
live for dark/light), optional root `constraints` (`fit` contain/fill, `align`, `safe_area` 0–20) and per-primitive
`constraint` anchors, plus bounded `keyframes` or `spring` animations over `opacity`, `scale`, `rotate`,
`translate_x`, `translate_y` and (on polylines) `trim`. Springs compile to 16 sampled keyframes; there is no
scripting. Bounds: scene JSON at most 4096 bytes, 24 primitives, 32 points per polyline, 4 tracks per primitive,
8 keyframes per track, durations/delays 100–10,000 ms with `delay_ms + duration_ms ≤ 10,000`. Reduced motion and
DND freeze a scene on its final pose.

## App functions and App Intents

Each AppFunction (Android) or App Intent (macOS) becomes one tool with a JSON Schema built from the app's own metadata. Use `tin list --all` to see the generated tool name, the package and the function id for the policy rule. Functions that can move money are listed as `refuse` and never run.
