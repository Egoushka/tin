# tin reference

Setup on real devices, every tool group, the measurements, and how speech and Presence work. The [README](../README.md) is the short version; flags and policy keys are in [guide/configuration.md](guide/configuration.md).

## On an Android phone

These steps need a phone, so CI does not run them.

You need an Android 16+ phone with USB debugging on, a Mac or Linux machine with `adb`, Rust, the Android NDK and JDK
17+, and [Shizuku](https://github.com/RikkaApps/Shizuku/releases) installed on the phone.

```text
rustup target add aarch64-linux-android
./scripts/build.sh                                   # Rust core → libtin.so → debug APK
adb install android/app/build/outputs/apk/debug/app-debug.apk
adb shell "$(adb shell pm path moe.shizuku.privileged.api | sed 's/package://; s/base.apk//')lib/arm64/libshizuku.so"
adb shell mkdir -p /data/local/tmp/tin
adb push examples/demo-policy.toml /data/local/tmp/tin/policy.toml
adb shell am start -n io.github.egoushka.tin/.MainActivity   # tap "Allow" in Shizuku's dialog
adb forward tcp:7381 localabstract:tin
```

To skip the build, install `tin-<version>.apk` from the [latest release](https://github.com/Egoushka/tin/releases/latest)
(or follow it with Obtainium, APK filter `tin-.*\.apk`; see [docs/home-updates.md](home-updates.md)). It is signed
with the same key as Home, which Home's voice binding needs. A debug build from here has another signer: uninstall one before installing the other.

Then point an MCP client at `http://127.0.0.1:7381/mcp` (`POST` with `Content-Type: application/json`; a request whose `Origin` or `Host` is not loopback is refused, so a web page cannot drive it), or run the acceptance script, which lists the tools and
sets one alarm (keep the phone unlocked; Android refuses device-state functions while locked):

```text
uv run scripts/accept.py --policy demo --alarm 13:37
```

Without the app, `adb shell /data/local/tmp/tin/bin/tin serve --stdio` speaks MCP over stdin and stdout, and
`tin list --all` shows every function and what the policy decides for it.

## On a Mac

This needs a Mac and a hand to add the shortcut, so CI does not run it.

With Rust installed:

```text
cargo build
mkdir -p ~/.config/tin && cp examples/macos-policy.toml ~/.config/tin/policy.toml
./target/debug/tin list --all                        # every App Intent and system verb, and the policy's verdict
uv run scripts/mac-check.py --count --read           # M1 and M3
```

An MCP client runs `target/debug/tin serve --stdio`. To call an intent, write its shortcut and add it once:

```text
./target/debug/tin shortcut com.sindresorhus.Week-Number GetWeekNumberIntent --out .
open "tin com.sindresorhus.Week-Number.GetWeekNumberIntent.shortcut"   # tap Add Shortcut
```

## Approve calls yourself

A call that changes something waits for an approvals server. [examples/pretend-phone/approve.py](../examples/pretend-phone/approve.py) is one: it prints each held call in your terminal, and typing `run` lets it through. It uses only Python's standard library.

It ran against the pretend phone, not yet against a real one. For a phone, the phone must reach the machine that runs `approve.py`, and that machine must reach the phone's `callback_listen` address. Both sides speak plain HTTP, so use a private network. Put the same token and key in files on both, and keep the terminal out of the agent's reach: whoever types there approves.

To write your own server, answer three requests:

| Request | Meaning |
|---|---|
| `PUT /items/ID` from tin, `Authorization: Bearer TOKEN` | Hold this call. `body.tool` and `body.arguments` say what it is. Answer 200 or 201. |
| `DELETE /items/ID` from tin | The call expired. Answer 204. |
| `POST CALLBACKdecision` to tin | JSON with `decision` (a random id), `id`, `action` (`run` or anything else to refuse), `at` (UTC time) and `sig`. |

`sig` is the hex HMAC-SHA256, under the shared key, of `decision|id|action|at|`. tin refuses a wrong signature and a decision older than the held call's lifetime. [Test vectors](../core/tests/fixtures/approvals-decision-vectors.json) are in the repo.

## Tools

- Turns every AppFunction on the phone into an MCP (Model Context Protocol, how AI clients call tools) tool with a
  JSON Schema, with no code per app. On one Android 17 phone that is 61 functions in 11 apps.
- Denies everything by default. A policy file on the phone names what is allowed.
- Refuses, whatever the policy says, every function of three packages, `com.ftband.mono` (monobank), `ua.privatbank.ap24` (PrivatBank) and `com.google.android.apps.walletnfcrel` (Google Wallet), and any function id containing
  `pay`, `transfer`, `topup`, `purchase`, `buy`, `send_money` or `sendmoney`. No other banking or wallet app is on the package
  list ([core/src/policy.rs](../core/src/policy.rs)). "Banking app" below means these three.
- Runs as the shell user (uid 2000, the user `adb shell` runs as) under [Shizuku](https://github.com/RikkaApps/Shizuku),
  so it keeps serving after the cable is pulled, and restarts itself if it dies.
- Answers only the shell user and root. Apps on the phone cannot connect, so no app can borrow its access.
- Serves system tools next to the AppFunctions, run as the shell user: `system__notifications` (banking apps' notifications are left out and counted; one-time codes in titles and text are masked as `[code]` and counted in `codes_masked`, per-app opt-out with `[notifications] show_codes`),
  `system__usage`,
  `system__foreground_app`, `system__screen_text` (a `uiautomator` dump, refused while a banking app is on screen),
  `system__screen_marks` (a screenshot with numbered boxes over tappable things, a numbered grid when the tree is empty; same banking refusal),
  `system__battery`, `system__connectivity`, and the write verbs `system__tap`, `tap_mark` (tap a numbered box), `swipe`, `type_text`, `key`, `launch`
  (refused for banking apps) and `settings_put`. Arguments are checked before anything runs.
- Holds every call that changes state (any write verb, any AppFunction the policy does not mark `read_only`) until
  the phone's owner taps Run on an approvals server: a service you run that shows the call and returns the decision ([what tin needs from it](guide/configuration.md#approvals); the one I use is not published). The decision comes back
  signed (HMAC-SHA256) to a listener that serves nothing else. Without an approvals server such calls are refused.

On a Mac the same core serves a second backend:

- Every App Intent that installed apps publish (`extract.actionsdata` under `/Applications` and
  `/System/Applications`) becomes a tool with a JSON Schema: 232 tools from 32 bundles on one Mac. An intent runs
  through a one-action shortcut that `tin shortcut` writes and signs; it has to be added to Shortcuts once, by hand.
  Intent parameters are not passed yet.
- Mac system tools: `system__memory` (RAM, pressure, swap), `system__processes` (top by resident memory),
  `system__stale_processes` (leftover MSBuild nodes, VBCSCompiler, vstest and test hosts; above a swap threshold it
  proposes kills), `system__launch_agents`, the held writes `system__clipboard_set` and the read
  `system__clipboard_get`, plus the held write verbs `system__kill` (checks the process start time
  again, so a reused pid is never killed), `system__quit_app` and `system__unload_agent` (never `com.apple.`).
- Speech to text on the phone (opt-in): `speech__transcribe` records until you stop talking and returns the text,
  recognised offline by Parakeet-tdt-0.6b-v3 (Ukrainian and English); a push-to-talk notification button and Quick
  Settings tile keep transcripts for `speech__push_to_talk`. See [Speech](#speech).
- Presence on the phone (opt-in): `presence__show` sends a typed preset, template or prompt to the tin app, which
  renders it with the Living Bento palette and respects reduced motion, DND and dark/light live; `presence__wait`
  holds a prompt until the owner taps, chooses or answers by voice and returns `{action, value}`. See
  [Presence](#presence).

## How it works

`tin` is one 570 KB Rust binary. On each `tools/list` it runs `cmd app_function list-app-functions`, parses the
AppSearch documents into tools, and filters them through the policy; `tools/call` runs `cmd app_function
execute-app-function` as a child process with argv, so arguments never pass through a shell. It serves MCP
streamable HTTP on the abstract Unix socket `@tin` and checks each connection's peer uid (`SO_PEERCRED`); adbd runs as
uid 2000, so `adb forward` gets through. On stock Android 17 SELinux already refuses app connections to that socket
before tin sees them.

The Android app does one thing: it asks Shizuku to start a service as the shell user, which copies `tin` out of the
APK to `/data/local/tmp/tin/bin/tin` (mode 700) and keeps `tin serve` running.

The invariant: a money function never reaches `cmd`. The money rule is checked before the allowlist, and a test with
a recording fake backend proves an allow entry for a banking app's `topUpPhone` produces zero backend calls.

## Numbers

An Android 17 phone, 2026-11-01, Settings `getBatteryDeviceState` (read-only), 20 calls per path after one
warm-up, nearest-rank percentiles. Source: `scripts/accept.py --bench 20`, two runs; full output in
[docs/results/2026-11-01-pixel-8a.md](results/2026-11-01-pixel-8a.md).

| Path | Run 1 p50 / p95 | Run 2 p50 / p95 |
|---|---|---|
| MCP client → tin over `adb forward` | 1501 / 1642 ms | 1474 / 1538 ms |
| raw `adb shell cmd app_function …` | 1497 / 2055 ms | 1467 / 1670 ms |
| `cmd` alone, timed inside tin | 1432 / 1565 ms | 1398 / 1441 ms |

The bridge is no slower than raw `adb shell` (p95 lower in both runs: one long-lived connection instead of a new
shell per call). What tin plus the USB hop add on top of `cmd` is 69–76 ms at p50 and 77–97 ms at p95. Almost all of
the 1.4 s is the function itself: an unknown function fails in 89–129 ms, so `cmd` and the system service cost about
0.1 s and Settings spends about 1.3 s building its answer.

## Speech

Add `[speech]` / `enabled = true` to the policy, push the model (`./scripts/speech-push-model.sh`, 670 MB, after
`bench/run-all.sh` has fetched it), open tin and grant the mic. The shell user cannot hold the mic, so the app's
foreground `SpeechService` records and decodes; tin reaches it through `@tin-speech`, a socket the Shizuku service
serves for root and shell only. Parakeet is an offline model, so Silero VAD cuts the mic stream into utterances and
each one is decoded whole. The Kotlin library in `android/speech` has no tin dependency.

Mac benchmark on FLEURS (`bench/run-all.sh` fetches the data and models and writes the table and method to `bench/results.md`, which is not kept in the repo): Parakeet int8
reaches 9.6% WER on all 750 Ukrainian test clips at 0.11× real time on 4 CPU threads. Phone numbers are pending:
`uv run scripts/speech-check.py` measures them once the phone is set up.

## Presence

Add `[presence]` / `enabled = true` to the policy. The core keeps a bounded state and event log; `tin serve` and
`tin agent` share it over `@tin-presence`, and the app's `PresenceClient` polls a pure render plan through the
Shizuku service and draws it in `PresenceView` (presets `thinking`, `listening`, `done`, `needs_you`, `wait`,
`celebrate`, `error`, or a parameterized template). Reduced motion makes transitions instant and disables haptics;
DND suppresses ambient and signal presences while keeping prompts static and silent; dark/light picks the palette
on every poll. Owner answers (`tap`, `choose`, `voice`) travel back through the app's socket bridge, never through
an MCP tool, and are logged (`presence__events`). Through the hub the tools are `phone__presence__*`; writes need
an approval or a lease. `intent: "scene"` accepts a declarative vector scene (up to 24 primitives, keyframes or
springs, anchors/constraints, no scripts) compiled by the core into a bounded palette-resolved plan and drawn by
`PresenceScene`; snapshots cover two complexity tiers.
