# Spec: one device fabric for agents (phone + Mac), with Presence animations

Date: 2026-12-20. Status: proposal; M0 clipboard verbs are in the same change. Owner words: "connect my
devices to one thing, that agents can use", "full controll over my phone so agent can do everytthing",
"custom animations with different difficulty with different intentions ... based on data it receives
as a way for communication with user", "same for mac", "idk if those should be separate apps or one,
investigate".

## Goal

One MCP endpoint lets an agent list and control the owner's phone and Mac with typed tools, one policy
and one approval ledger. The phone also becomes an expressive surface: an agent sends intent and data,
and the phone renders a custom animation or waits for the owner's answer.

Verdict on one app or two: **one hub, two native device agents, one repo (`tin`)**. A single phone/Mac
binary cannot hold Shizuku/AppFunctions on Android and TCC/App Intents on macOS. Agents should not see
two endpoints or two policies. The shared Rust core already holds policy, gate and MCP; extend it.

## Facts this rests on

- `tin` is one Rust binary. On Android it runs as the shell user (uid 2000) started by Shizuku, serves
  MCP on abstract socket `@tin`, and reaches the computer only through `adb forward`; it never dials out.
  It already exposes AppFunctions, notifications, usage, foreground app, screen text, `screen_marks` /
  `tap_mark`, battery, connectivity, tap/swipe/type/key/launch/settings put, and opt-in speech.
- On a Mac the same core lists 232 App Intents from 32 bundles, but runs them through one-action
  Shortcuts with no parameters, and has only seven system verbs: memory, processes, stale processes,
  launch_agents, kill, quit_app, unload_agent. `docs/specs/2026-11-02-macos-backend.md` records this.
- Existing control is split: tin phone over adb, tin Mac over stdio, `bin/ws_device.py` +
  `context/devices/{phone,mac}.toml` for metrics and a few actions, and `bin/mac` / `bin/mac-act` fixed
  actions. There was no clipboard action on the Mac until this change.
- Writes wait for a signed decision from the approvals app (`gate.rs`, `approvals`). A money function
  never reaches the backend; the rule is checked before the allowlist.
- Recent releases:
  - OpenAI Skydive, 2026-12-14 (Windows 2026-12-18), <https://openai.com/index/meet-skydive/>: voice or
    typing controls a computer, the owner watches and redirects, advertised over 10x faster than its
    previous computer use.
  - OpenAI GPT-Live-1.2, 2026-12-18, <https://openai.com/index/introducing-gpt-live-1-2/>: full-duplex
    video/audio; listen, speak and see at once; API for audio-visual agents.
  - OpenAI Intelligent UI, GPT-6 2026-10-07 <https://openai.com/index/gpt-6-for-everyone/>, engineering
    post 2026-12-18 <https://releasebot.io/updates/openai>: model composes interactive interfaces from
    low-level JSX components; server compiler, client runtime and native renderers; streaming and
    sandboxing.
  - Google Gemini agent, 2026-12-09/16, <https://9to5google.com/2026/12/16/gemini-agent-rollout/>: one
    continuous agent conversation across Android, iOS, Mac, Windows and web; an Agent tab; rollout in
    four countries.
  - Claude Code 2.1.353, December 2026, <https://releasebot.io/updates/anthropic>: MCP-server skills GA,
    sandboxing, background work, cloud sessions.

## Design

### One hub, two native agents

```text
MCP clients -> agentgateway /mcp/tin -> tin hub (nickel)
                                         ├─ capability catalog, policy, leases, audit
                                         ├─ signed approvals -> approvals app on phone
                                         └─ outbound TLS connection from each device
                                              ├─ phone agent: tin app + Shizuku (Android)
                                              └─ mac agent: launchd/menu-bar app (Rust core + Swift helper)
```

- Hub on nickel behind `agentgateway`, reachable by every agent; devices open an outbound authenticated
  connection (device key, TLS over tailnet) and reconnect automatically. No inbound port on phone/Mac.
- Keep local fallbacks: `@tin` + `adb forward` on the phone and `tin serve --stdio` on the Mac.
- One policy source; hub evaluates and the device re-evaluates. A hub bug cannot widen a device's policy.
- One approval path: existing approvals server and app; add lease cards and one-tap stop.
- Tool names at the hub are device-prefixed: `phone__*`, `mac__*` (no collision between two `system__*`
  tables). A small stable core stays listed (state, screenshot, input, launch, clipboard, presence,
  stop); the long-tail app catalog is searched and invoked by name so 290+ tools do not flood context.
- Device health is part of the catalog: online, last seen, locked, missing TCC permission, policy
  version. `tin__doctor` keeps its no-data rule.

### Policy and control leases

Tap-per-click does not work for full control. Add leases:

- Verdicts: `allow` (read), `ask` (one write), `lease` (named verbs for a short window after one tap),
  `deny`. Money stays an unconditional refusal in the device core.
- A lease carries device, allowed verbs, optional app/scope filter, expiry (starting value 10 min) and
  an audit id. The device shows a persistent indicator (menu-bar item on Mac, notification/overlay on
  phone) and a local stop; the owner can revoke from approvals too.
- Every call inside a lease is still logged with tool, argument summary, result and lease id. Writes
  outside the lease ask per call. `clipboard_set`, `type_text` and secrets stay out of a lease unless
  the approved card names them.
- Signed decisions use the existing HMAC path; lease ids are scoped to one device and never accepted
  after expiry. Device keys are per device and revocable from the hub.

### Phone agent (full control)

Keep what exists. Add verbs needed for "everything":

- clipboard get/set, files and content providers, intents/broadcasts/URLs, install/update APK,
  media/volume/network controls, accessibility service and UI event stream.
- Shizuku runs as the shell user, so it can `pm grant` tin's own runtime permissions (subject to one
  visible approval). No default root; root is a separate explicit opt-in if ever wanted.
- UI fallback stays `screen_marks` + `tap_mark` for apps with no AppFunctions.
- Limits stay: money never runs; keyguard/locked screen and `FLAG_SECURE` wait for the owner; no work
  profile or other users.

### Presence: custom animations as communication

A typed channel from agent to owner on the phone, separate from system UI.

- Tool family `presence__*`: `presence__show` takes `intent`, `energy`, `data`, `lifetime`, `reply`
  (optional), plus optional `scene`; `presence__update`; `presence__dismiss`; `presence__events` or a
  held call waits for the owner's tap/voice answer.
- Two axes:
  - **Attention/energy**, tied to incoming data (urgency, confidence, importance): `ambient` subtle and
    self-fading; `signal` clear state change; `prompt` interactive and waits for the owner, returning
    `{action, value}` to the calling session.
  - **Authoring complexity**: 0 preset intents (`thinking`, `listening`, `done`, `needs_you`, `wait`,
    `celebrate`, `error`); 1 parameterized template (tokens, shape, timing, text); 2 declarative custom
    scene (vector primitives, keyframes/springs, constraints). No arbitrary JS in v1; renderer is
    sandboxed and bounded by battery/CPU.
- Renderer lives in the tin app (and Tin Home where a tile fits). It uses the Living Bento palette and
  motion rules: reduced motion is respected live, no haptics unless the scene asks, DND and dark/light
  apply, and it never imitates system dialogs or payment UI.
- Events (tap, choose, dismiss, voice) go back to the waiting session, approval item or event log.
  Kiwi, approvals and chargehand can emit the same intents.
- Share the scene/runtime shape with the Wardroom live-visual work when that lands; one renderer is
  cheaper than two.

### Mac agent (full control)

A signed launchd/menu-bar agent running in the owner's GUI session, not a forced SSH command.

- Screen: ScreenCaptureKit screenshot; Accessibility tree and numbered marks (port `screen_marks`);
  window list/focus; refuse while the screen is locked.
- Input: CGEvent click, drag, scroll, type, key; Accessibility menu automation. Each is a typed verb;
  writes need an approval or lease.
- Clipboard: `clipboard_get` via `pbpaste`; `clipboard_set` via `osascript` with text passed as argv
  (never a shell). **Implemented in this change** under the Mac `system__*` verbs; hub maps them to
  `mac__clipboard_get` / `mac__clipboard_set`.
- Apps and files: launch/focus/quit, AppleScript with bundle allow-list, App Intent parameter passing
  (one-time Shortcuts import stays until replaced), scoped file read/write/copy, shell argv with
  deny-list behind approval/lease. Existing memory/processes/stale/launchd verbs stay.
- TCC onboarding: a setup command walks Screen Recording, Accessibility, Automation and Input
  Monitoring prompts. macOS cannot grant these silently; `tin doctor` reports what is missing. Locked
  screen, OS auth sheets, secure input and money are not bypassed.

### Recent releases to borrow

- **Skydive**: add a live watch/steer session for Mac and phone (frame preview, current action,
  take-over, stop) and voice input through tin's existing speech; control becomes a continuous
  interruptible session, not isolated calls.
- **GPT-Live-1.2**: make phone camera/screen/mic an explicit opt-in duplex stream with a visible
  indicator, pause and on-device speech; frames on demand, not permanent upload.
- **Intelligent UI**: use a constrained scene spec + compiler/runtime + native renderer for Presence and
  Wardroom; keep curated defaults, streaming partial scenes, sandboxing.
- **Gemini agent**: persistent agent session identity with phone/Mac handoff; hub routes a session to
  the active device and shows where it is running.
- **Claude Code MCP skills / background work**: package multi-step device recipes as MCP skills and
  let background device jobs run under leases.

## Milestones and checks

| Id | What | Check |
|---|---|---|
| M0 | Mac clipboard get/set | `cargo test --test macos` passes clipboard read, held write + title, bad args before an approvals item; clippy clean. Done in this change. |
| M1 | Hub + Mac agent core | two fake agents connect outbound; `mac__clipboard_get/set` route through hub; screenshot, AX marks and CGEvent input are typed; one lease covers an approved write sequence and expires; hub cannot bypass device deny; tests with fake devices and synthetic outputs. |
| M2 | Phone outbound + `phone__*` | phone connects outbound without adb; `phone__*` maps the existing phone verbs; lease approval and stop work end to end; disconnecting adb leaves the hub path working. Done in this change. |
| M3 | Presence v1 | presets + ambient/signal/prompt; a prompt holds and returns tap/voice to the caller; reduced motion and DND tests; event log. Done in this change: `core/src/presence.rs`, `core/tests/presence.rs`, `@tin-presence` plus the app renderer/bridge; `cargo test --test presence` and `--test fabric` pass. |
| M4 | Presence scene DSL | schema/validator, sandboxed renderer, resource bounds and snapshot tests at 2 complexity tiers. Done in this change: `core/src/scene.rs` validates and compiles declarative vector scenes (24 primitives, keyframes/springs, constraints, palette tokens) to bounded render plans; `PresenceScene` draws them in the app; `cargo test --test scene` runs bounds, live palette/motion and two-tier snapshot checks. |

## Open decisions

1. Hub transport: agentgateway route with a new `tin` stack on nickel, or a standalone stack port. Starting
   recommendation: agentgateway `/mcp/tin` backed by a small tin hub service. **Resolved in code:** `tin hub` takes
   the outbound agent handshake on `--listen` and serves MCP HTTP `/mcp` and `GET /health` on `--mcp-listen`, so the
   tailnet port carries only devices while agentgateway reaches the internal listener over the container network and
   adds the client API key plus a backend bearer token (`TIN_HUB_MCP_TOKEN`).
2. Lease defaults: 10-minute duration and which verbs are leaseable; clipboard write and typing are the
   first candidates for exclusion.
3. Presence renderer home: tin app first, Tin Home tile later; share with Wardroom when its runtime is
   concrete.
4. Mac App Intent parameters: generate Shortcuts with bound inputs or move to a native AppIntents runner.
