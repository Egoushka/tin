---
title: "Troubleshooting"
description: "Fix the common tin failures: no tools listed, refused calls, an approvals gate that is off, blocked connections and timeouts."
order: 30
section: "Reference"
---

Start with the `tin__doctor` tool. It reports the policy path and status, the tool counts, whether the approvals server is configured and reachable, and rules that match nothing. It reads no device data.

## The tool list is empty

Cause: the policy is missing or names nothing. tin denies everything by default. `tin serve` prints `no policy at <path>; every function is denied` when the file is missing, and `tin__doctor` reports `the policy has no [[allow]] or [[approval]] rule, so every function is denied`.

Fix: put a policy at `/data/local/tmp/tin/policy.toml` (`~/.config/tin/policy.toml` on a Mac), or pass `--policy FILE`. Samples are in `examples/`. Run `tin list --all` to see what it decides.

## An expected tool is missing

Cause: a rule names a function that does not exist on this device. `tin__doctor` says `rule <package> <function> matches no function on this device (check the spelling and that the app is installed)`.

Fix: copy the package and function id from `tin list --all`. Install the app if it is missing. Use `function = "*"` for every function of a package.

## unknown or not allowed tool

Cause: the call names a tool the policy does not allow, or one the device does not have.

Fix: add a rule for it, or check the spelling against `tin list --all`.

## approval required: ... tin has no approvals gate running

Cause: the call changes state, and tin has no way to ask you. Either the policy has no `[approvals]` table, or the gate is off. `tin__doctor` says which.

Fix: add the `[approvals]` table ([Configuration](configuration.md#approvals)). If the gate is off because of the key, see the next entry.

## The approvals gate is off

Symptom: `tin: approvals gate is off, so writes are refused and reads still work: <reason>`.

Cause: the key file could not be read, or it is shorter than 32 bytes after trimming (`approvals key is <n> bytes after trimming, need at least 32`). A missing token file or an invalid URL stops tin from starting instead.

Fix: put the approvals server's `APPROVAL_HMAC_KEY` in `key_file`, at least 32 bytes, then restart tin.

## The approvals server is not reachable

Symptom: `tin__doctor` reports `the approvals server is not reachable (<error>), so held calls cannot reach the phone`.

Cause: the `url` is wrong, the server is down, or the phone cannot route to it. The error text comes from the connection attempt, for example `address does not resolve`.

Fix: check `url` from the phone, and check the network between them.

## Waiting for a tap in the approvals app

Symptom: a write call returns `Waiting for a tap in the approvals app. Call approval__wait with ticket <id> to keep waiting.`

Cause: this is normal. The call is held until you decide, and it stops waiting after `wait_secs` (default 50).

Fix: tap Run in the approvals app, and have the agent call `approval__wait` with the ticket. A call you deny returns `denied in the approvals app (<action>); not run`. A call nobody decided in `ttl_secs` (default 900) returns `<ticket> expired without a decision; not run`. Held calls are lost when tin restarts (issue 65).

## refused: ... moves money

Symptom: `refused: <function> moves money, and tin never runs such functions, approval or not. Open the app yourself instead.`

Cause: the package is a banking package, or the function id contains a money word. No policy entry lifts this.

Fix: none by design. A harmless function with a matching name is also refused. That is the safe direction.

## refused: ... is a banking app

Symptom: `refused: <package> is a banking app, and tin does not open banking apps` from `launch`, or `... does not read money screens` from the screen tools.

Cause: a banking app is the target or is on screen.

Fix: leave the banking app, then call again.

## A connection is refused

Symptom: the MCP client gets HTTP 403, or `tin: refused connection from uid <n>` appears in tin's log.

Cause: tin answers only the shell user and root, and only loopback `Origin` and `Host` values. An app on the phone or a web page on another site cannot connect.

Fix: reach tin through `adb forward tcp:7381 localabstract:tin` and use `http://127.0.0.1:7381/mcp`. Check it with `tin probe`, which prints the status of `GET /health`.

## Device-state functions fail

Cause: Android refuses device-state functions while the phone is locked. The README says to keep the phone unlocked for the acceptance run.

Fix: unlock the phone.

## timed out after 30 s

Symptom: an error such as `cmd timed out after 30 s`.

Cause: the backend command took longer than its 30 second limit on Android.

Fix: call again. Some app functions are slow: Settings took about 1.3 s for one read in the recorded benchmark ([docs/results/2026-11-01-pixel-8a.md](../../docs/results/2026-11-01-pixel-8a.md)).

## The APK will not install over another build

Cause: a debug build and the release APK have different signers. The voice binding between the tin app and Tin Home needs one signer.

Fix: `adb uninstall` the installed one, then install the other.

## Report a problem

Open an issue at [github.com/Egoushka/tin/issues/new/choose](https://github.com/Egoushka/tin/issues/new/choose). Run `tin doctor` (on the phone: `adb shell /data/local/tmp/tin/bin/tin doctor`; on a Linux computer: `tin doctor --platform macos`) and paste everything it prints: it names settings but never their values, and sends nothing. Include the tin version, the phone model and Android version (or the Mac and macOS version), the command or tool call, and the output with the `tin__doctor` report.
