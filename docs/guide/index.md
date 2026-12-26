---
title: "Overview"
description: "tin lets an AI agent use an Android phone or a Mac through MCP, with a deny-by-default policy and a tap to approve every change."
order: 1
section: "Get started"
---

tin is a small Rust program that turns what a phone or a Mac can do into tools for an AI agent. The agent talks to it over MCP (Model Context Protocol, the way AI clients call tools). Nothing runs unless a policy file names it, anything that changes state waits for a tap in an approvals app, and anything that moves money never runs.

## Who it is for

You run an MCP client (a coding agent, a chat client) on a computer. You want it to read your phone's state, or call an app's own functions, without it tapping pixels from screenshots. You are comfortable with `adb`, a terminal and a TOML file.

## What it gives the agent

- **Android AppFunctions.** Android 16 lets apps publish typed functions such as "create an alarm". tin lists every one on the phone and exposes each as an MCP tool with a JSON Schema.
- **Android system tools.** Notifications, usage, the foreground app, screen text, a screenshot with numbered boxes, battery and connectivity, plus write verbs such as `tap`, `swipe`, `type_text`, `key`, `launch` and `settings_put`. See [Tools](tools.md).
- **macOS App Intents and system tools.** The intents that installed apps publish become tools, next to memory, process and launch-agent tools.
- **Speech to text on the phone** (off by default): `speech__transcribe` and `speech__push_to_talk`.
- **Presence on the phone** (off by default): `presence__show` renders presets, small templates or bounded declarative scenes with the Living Bento palette; `presence__wait` holds a prompt until the owner taps, chooses or answers by voice.

## How it works

`tin` is one binary. On Android it runs as the shell user (the user `adb shell` runs as), started by the tin app through [Shizuku](https://github.com/RikkaApps/Shizuku). It serves MCP over HTTP on an abstract Unix socket named `@tin`, and your computer reaches it with `adb forward`. Each tool call is checked against the policy first. A call that changes state is held until you tap Run on an approvals server that you run ([settings](configuration.md#approvals)). The call arguments never pass through a shell. The code is in [core/src](../../core/src).

## What it does not do

- Whatever the policy says, it refuses every function of three packages, `com.ftband.mono` (monobank), `ua.privatbank.ap24` (PrivatBank) and `com.google.android.apps.walletnfcrel` (Google Wallet), and any function id containing `topup`, `pay`, `transfer`, `purchase`, `buy`, `send_money` or `sendmoney`. No other banking or wallet app is on the package list ([core/src/policy.rs](../../core/src/policy.rs)). A false positive is the safe direction.
- It does not call out to a server from the phone, serve other users or work profiles, or run on iOS.
- It does not pass App Intent parameters on the Mac yet.
- It has no TLS: the approvals server URL is `http://`, meant for a private network.

## Where it stands

The repository's README marks the project as active. Read the [troubleshooting](troubleshooting.md) page first when something does not work, and [Configuration](configuration.md) for every policy key.

## Licence

tin is MIT, except two folders under GPL-3.0: `android/kvaesitso` and `android/home` (see [LICENSE](../../LICENSE) and [android/home/LICENSE](../../android/home/LICENSE)).

## Report a problem

Open an issue at [github.com/Egoushka/tin/issues/new/choose](https://github.com/Egoushka/tin/issues/new/choose). Include:

- the tin version (the first line `tin serve` prints, or `version` in the `tin__doctor` report);
- the phone model and Android version, or the Mac and macOS version;
- the command or tool call you ran;
- the output, including the `tin__doctor` report. It holds no device data and no secret values.
