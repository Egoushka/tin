# AGENTS.md

## Layout

- `core/`: Rust crate `tin-core`, binary `tin`. `metadata.rs` (AppSearch documents → tools), `policy.rs`,
  `mcp.rs` (protocol 2025-06-18), `backend.rs` (`cmd app_function`, shell argv), `transport.rs` (stdio, HTTP on
  `@tin`, the decision-only TCP listener), `system.rs` (the `Verb` type and the Android verbs: each verb's schema, argv, describe and run sit in one definition, no wildcard arms; their dump parsers),
  `gate.rs` (held calls, the approvals client, decision signatures), `macos.rs` (the macOS backend: actionsdata →
  tools, the shortcut writer, Mac verbs defined the same way, and their parsers), `speech.rs` (speech tools, a client of `@tin-speech`), `presence.rs` (Presence state, presets/templates, prompts, event log, render plans and `@tin-presence`), `scene.rs` (Presence scene DSL validator/compiler: vector primitives, anchors/constraints, keyframes/springs, resource bounds).
  `marks.rs` (`system__screen_marks` / `system__tap_mark`: numbered boxes drawn on a screenshot, a grid when the tree is sparse; uses the `png` crate).
  `telemetry.rs` (one OTLP span per tool call, `[telemetry]` in the policy; no args or results in spans).
- `android/app`: Kotlin host app `io.github.egoushka.tin`; `TinService` is the Shizuku user service, runs
  `tin serve` and (when the policy has `[hub]`) `tin agent`, `SpeechBridge` serves `@tin-speech` inside it,
  `PresenceBridge` forwards the app's renderer to `@tin-presence`, `PresenceClient` polls render plans,
  `PresenceView` draws them and `PresenceScene` draws compiled scenes; `SpeechService` owns the mic and the model in the app process.
- `android/speech`: speech library (no tin dependency): VAD + Parakeet through sherpa-onnx, push-to-talk, protocol.
  Its build downloads the sherpa-onnx AAR (pinned by SHA-256) into `android/speech/libs/`.
- `bench/`: speech benchmark on the Mac (`run-all.sh`, results in `bench/results.md`).
- `scripts/`: `build.sh`, `accept.py` (A6–A8), `peer-check.sh` (A5), `system-check.py` (D1–D6), `mac-check.py` (M1–M3),
  `speech-check.py` (S7–S8), `speech-push-model.sh`.

## Commands

- Tests (A1–A3, S1–S8, M1 and M3–M5 on fixtures, no phone or live Mac): `cargo test`; CI also runs `cargo clippy --all-targets -- -D warnings`.
  `mcp_http_over_unix_socket` and `http_decision_routes` bind sockets, so they fail inside a sandbox that blocks binds.
- Build the APK: `JAVA_HOME=<JDK 17+> ./scripts/build.sh` (NDK path: `ANDROID_NDK_HOME`, default the Homebrew one).
- Device checks: phone on USB, unlocked, tin serving, demo policy pushed:
  `./scripts/peer-check.sh`, `uv run scripts/accept.py --policy demo`, `uv run scripts/accept.py --bench 20`.
  `--policy demo` no longer creates an alarm: without `[approvals]` it checks the call is refused.
  System tools: push `examples/system-policy.toml` with `[approvals]` filled in, then `uv run scripts/system-check.py
  --read`, `--bench 20`, `--write` (needs taps), `--bank` (a banking app open), `--listen`; `--callback URL` from the box.
- Mac checks: `cargo build`, then `uv run scripts/mac-check.py --count --read`; `--bench 20` after the Week Number
  shortcut is added. `ps` and `shortcuts` need to run outside a sandbox.
- Presence: `cargo test --test presence --test scene --test fabric` (synthetic devices, no phone; `scene` includes the two-tier snapshots, refresh with `UPDATE_SCENE_SNAPSHOTS=1` only after reviewing); Android compile covers the renderer/bridge.
- Speech: `cd android && ./gradlew :speech:testDebugUnitTest` (no phone). On the phone: `[speech] enabled = true` in
  the policy, `./scripts/speech-push-model.sh`, open tin, then `uv run scripts/speech-check.py` (S7) and
  `--mic 5` (S8). Both scripts exit 2 with "no device" when no phone is attached.
- Home (`android/home`, no phone): `cd android && ./gradlew :home:testDebugUnitTest :home:lintDebug :home:assembleRelease`
  (JDK 21). The release build is debug-signed unless `tin.signing.*` is set, so `android/home/build/outputs/apk/release/home-release.apk` installs.
- Install Home without a laptop build: a merge to `main` publishes a GitHub release signed with the Tin release key and
  the phone follows it with Obtainium (`docs/home-updates.md` has the one-time setup). For a PR's own build, CI uploads
  the APK as the artifact `home-release-<commit sha>` (debug-signed with the runner's key, so `adb uninstall
  io.github.egoushka.tin.home` first, which clears Home's data and the Home role):
  `gh run list -R Egoushka/tin --workflow ci --commit <sha> --json databaseId --jq '.[0].databaseId'`, then
  `gh run download <id> -R Egoushka/tin -n home-release-<sha> -D <dir>` and `adb install -r <dir>/home-release.apk`.
  Home's `versionCode` is the commit count and `versionName` is `0.1.<count>`; `BuildConfig.GIT_SHA` is the short SHA.
- Home baseline (phone on USB, unlocked, Home installed): `./scripts/home-baseline.sh [launches=20]` starts Home that
  many times, prints the median and p95 `TotalTime`, then the janky-frame percentage after 10 drawer opens, and
  appends them to `docs/results/<date>-home-baseline.md`. `./scripts/home-jank.sh [opens] [apk]` is the drawer half
  alone. Each launch is `am start -S -W` with Settings on top: Home is the default launcher, so after a plain
  `force-stop` the system restarts it and `am start -W` reports `TotalTime: 0`; the baseline aborts on a 0. Both
  scripts exit non-zero without a phone; the baseline exits 2 with "no device".
- Home's mic: the debug build keeps a scripted engine; `./gradlew :home:installDebug -Ptin.voice=real` makes it bind tin's
  `VoiceService`. Both APKs need one signer or the `VOICE` permission is not granted and the mic falls back to the
  assistant. `tin.voice.uses` (a count, never text) lives in Home's DataStore `tin.voice`.
- CI (`.github/workflows/ci.yml`): `cargo test`, `scripts/build.sh` (APK), `:speech:testDebugUnitTest`,
  `:home:testDebugUnitTest`, `:home:assembleRelease` (uploaded as `home-release-<sha>`, kept 30 days); on `main` with the signing secrets, a
  `release` job publishes `v0.1.<count>`.

## Rules

- A money function (`policy::is_money`) never reaches the backend. Don't add a path around it; widen the word or
  package lists instead. A false positive is the safe direction.
- The backend runs `cmd` with argv, never through a shell.
- A state-changing call never runs without a verified `run` decision. System verbs carry their kind in `system::VERBS`;
  an AppFunction is read-only only when its allow rule says `read_only = true`.
- `system__screen_text` checks the foreground app and every node's package against the money list; keep both checks.
- The decision signature must match approvals' `contract/fixtures/decisions/vectors.json` (copied to
  `core/tests/fixtures/`); refresh the copy when approvals changes it.
- Shizuku starts the service with umask 0: set every file mode explicitly (`Os.chmod`).
- Tool names are `<last two package segments>__<method>`; tests and `accept.py` depend on them.
- `policy.rs` and `gate.rs` stay platform-free: platform code goes behind `Backend` (`functions`, `verbs`,
  `instructions`) and each verb's `Action`.
- Mac write verbs validate their arguments in `argv` so a bad call fails before an approvals item exists; never
  unload a `com.apple.` agent, and `kill` re-reads the start time before signalling.
- Never commit raw `ps`, `launchctl` or `vm_stat` output from a real Mac: the Mac fixtures are synthetic.
- Speech is off unless the policy enables it, and both ends (Rust `speech.rs`, Kotlin `SpeechServer`) check that a
  `file` is a bare `.wav` name; keep the two rules the same.
- The app must declare `implementation(files("../speech/libs/sherpa-onnx-<v>.aar"))`: a library module cannot carry a
  local AAR, so `:speech` only compiles against its classes.
- Presence is off unless `[presence] enabled = true`; owner answers come only from the local `@tin-presence`
  bridge (uid-checked), never an MCP tool; render plans apply reduced motion, DND and dark/light on every state
  poll; keep the presets/templates/scenes bounded and no arbitrary JS; scene plans only draw Canvas primitives
  with palette tokens resolved per env, and the Kotlin renderer re-caps every array.
- Error text goes through `redact::redact` (in `tool_error`) before it reaches the model: one-time codes, `key=value`
  secrets, bearer tokens and long opaque tokens are masked. Successful output is not redacted.
- `tin__doctor` is the one tool the policy cannot hide. It reports setup health only (policy found, rule typos,
  approvals files readable) and never a secret value or device data; keep it that way when adding fields.

## Landing

This repo lands directly through the landing service (`land = true` in the workspace `repos.toml`, chargehand `land serve`, D-274): `ws ship` hands the commit to the service, which merges it onto its own main, runs the check once on the merged tree, pushes GitHub (the saved copy) and answers with one verdict; no PR, no rebase turn. A change to a workflow, CODEOWNERS or a guard or secrets-policy path stays a PR (a second reader).
- Check: `cargo test` at the root (the `core` crate), about 54 s cold and 10 s warm in the service checkout. The Android modules are not tested by it (no JDK on the box): they are tested by `ci` on GitHub after the landing.
- After a landing GitHub sees an owner push to `main`, so the workflows run as they did after a merge: `ci` (core tests and clippy, the APK builds, signed with the release key and published as before, the emulator tests) and `readme`. Tags, pins and deploys are untouched: nothing here deploys on a main push.
- Gotcha: `land_gate` is `ci`. A red Android job on `main` closes the breaker, so the next change ships as a PR until `main` is green again.
