<!-- readme:header:start -->
<picture>
  <source media="(max-width: 600px)" srcset=".github/readme/welcome-phone.svg">
  <img alt="tin: a shelf of labelled tins, one phone job in each. Battery and network open freely, the alarm waits for your tap, and the money tin is welded shut." src=".github/readme/welcome.svg" width="100%">
</picture>

<p>
  <a href="https://github.com/Egoushka/tin/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Egoushka/tin/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="Licence: MIT" src="https://img.shields.io/badge/licence-MIT-5f5a51"></a>
</p>

Let an AI agent use your Android phone or Mac through typed tools, with every change waiting for your yes.

## What your agent can open

- **Set an alarm without looking at the screen.** Android 16 lets apps publish typed functions, and only the system's own assistant may call them. tin gives them to any AI client that speaks MCP (Model Context Protocol, how AI clients call tools). One Pixel 8a listed 61 functions in 11 apps, with no code written per app.
- **Hand over a phone and keep the last word.** The agent asks; the call waits; you type `run` or tap. The answer comes back signed, so the agent cannot approve itself through tin.
- **Drive apps that publish nothing.** `system__screen_marks` returns a screenshot with numbered boxes and `system__tap_mark` taps one by number. Every tap waits for you.
- **Ask one address about two devices.** `tin hub` puts a phone and a Mac behind one MCP server as `phone__*` and `mac__*`. Each device checks its own rules again, so the hub cannot give away more than the device allows.
- **Let an agent reach you.** `presence__show` draws a question on the phone and `presence__wait` returns what you tapped, chose or said.
- **Talk to it offline.** `speech__transcribe` turns speech into text on the phone, in English and Ukrainian, with no cloud service. Accuracy is measured on a Mac so far, not yet on a phone.

## Try it with a pretend phone

No phone needed. The script starts tin with the function list a real Pixel 8a gave, and plays an agent that asks for four things. Two prompts are answered for you: `run`, then `no`.

```sh
git clone --depth 1 https://github.com/Egoushka/tin && cd tin
cargo build
./examples/pretend-phone/run.sh
```

What it prints, shortened:

```text
agent: system__battery
  done: {"health":"good","level_percent":81,"plugged":"usb","status":"charging",...}

"urbandroid_sleep__createAlarm" wants to run with {"hour": 7, "minute": 30}
type "run" to allow it, anything else refuses:
agent: urbandroid_sleep__createAlarm
  done: {"androidAppfunctionsReturnValue": ["pretend phone: alarm set"]}

"system__tap" wants to run with {"x": 540, "y": 1200}
type "run" to allow it, anything else refuses:
agent: system__tap
  refused: denied in the approvals app (deny); not run

agent: ftband_mono__topUpPhone
  refused: ...topUpPhone moves money, and tin never runs such functions, approval or not.

what reached the phone:
app_function execute-app-function --package com.urbandroid.sleep ... --parameters {"hour":7,"minute":30}
```

The [policy](examples/pretend-phone/policy.toml) allows the top-up by name, and it is still refused. Run `./examples/pretend-phone/run.sh ask` to answer the prompts yourself.

## Quickstart

See what the policy decides for each tool, then run the tests that hold the money rule. It needs Rust and git, no phone and no account.

```sh
git clone --depth 1 https://github.com/Egoushka/tin && cd tin
cargo build
./target/debug/tin list --all --platform macos --policy examples/macos-policy.toml
cargo test --test bridge policy_
```

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/readme/demo-dark.svg">
  <img alt="Terminal recording: tin list and the money-rule tests: recorded from a clone on Linux" src=".github/readme/demo-light.svg">
</picture>

<sub>One real run from a clone of this repo on Linux, recorded by the commands in <a href="https://github.com/Egoushka/tin/blob/main/.github/readme/readme.toml">.github/readme/readme.toml</a>: the policy's verdict on the Mac system tools (a Mac also lists every installed App Intent; Linux has none), then the tests that show a money function never reaches the backend. A phone is not needed for either.</sub>

### Put it on your devices

- **Android phone:** Android 16 or newer, USB debugging and [Shizuku](https://github.com/RikkaApps/Shizuku/releases), which lets an app run commands as the `adb shell` user. Take `tin-*.apk` from the [latest release](https://github.com/Egoushka/tin/releases/latest) or build it: [steps](docs/reference.md#on-an-android-phone).
- **Mac:** build with Rust and point an MCP client at `tin serve --stdio`: [steps](docs/reference.md#on-a-mac).
- **Approvals:** calls that change something need an approvals server. [`approve.py`](examples/pretend-phone/approve.py) asks in your terminal, and the [three requests](docs/reference.md#approve-calls-yourself) it answers are written down so you can build your own.

The command line alone installs from source. `tin doctor` prints a report you can paste into an issue: setting names, never values.

```sh
cargo install --locked --git https://github.com/Egoushka/tin tin-core
tin doctor --platform macos
```

## What it does

1. The tin app asks Shizuku to run the `tin` binary as the shell user, so it keeps serving after the cable is pulled.
2. When a client asks for tools, tin reads the functions apps publish and turns each into a tool with a JSON Schema.
3. `policy.toml` decides. Nothing is allowed until a line names it, and the money rule is checked first.
4. A read runs at once. A change is held until a signed `run` arrives.
5. Only the shell user and root may connect, so another app on the phone cannot borrow its access.

Measured on a Pixel 8a, tin over USB took as long as plain `adb shell`: 1501 ms against 1497 ms at the median, almost all of it the app's own work ([full run](docs/results/2026-11-01-pixel-8a.md)). On a Mac the same binary offers the App Intents apps publish and system tools for memory, processes and launch agents.

## What it does not do

- It does not know every bank. The money rule blocks three packages outright and any function whose id contains words such as `pay`, `transfer` or `buy`. Add nothing from your own bank to the policy.
- It does not judge a tap. An approved tap on a pay button is a tap, so read what you approve.
- It does not pass parameters to App Intents on a Mac yet, and each intent has to be added to Shortcuts once by hand.
- It does not remember held calls across a restart ([#65](https://github.com/Egoushka/tin/issues/65)).
- It does not run on iOS, and it does not serve other users or work profiles on the phone.

## Where it is going

The aim is a phone that gains tools as you use it, with every change still in your hands.

| What | State | Source |
|---|---|---|
| App functions, system tools and approvals on a phone | Works today | [device run](docs/results/2026-11-01-pixel-8a.md) |
| One hub for a phone and a Mac | Works today | [spec](docs/specs/2026-12-20-device-fabric.md) |
| Group and mute notifications, with nothing leaving the phone | Planned | [#49](https://github.com/Egoushka/tin/issues/49) |
| Teach once: a flow the agent got right becomes a new tool, for apps that publish none | Idea | [#7](https://github.com/Egoushka/tin/issues/7) |
| One stop button for every write | Idea | [#74](https://github.com/Egoushka/tin/issues/74) |
| Approvals inside the MCP client, with no separate server | Idea | [#72](https://github.com/Egoushka/tin/issues/72) |
| Checks on GrapheneOS | Planned | [#8](https://github.com/Egoushka/tin/issues/8) |

## Read more

- [Guide](https://hrabovskyi.online/projects/tin/docs/): install, configuration, troubleshooting (source in [docs/guide](docs/guide)).
- [Reference](docs/reference.md): device setup, every tool group, how it works, numbers, speech, Presence.
- Designs and their checks: [app functions](docs/specs/2026-11-01-appfunctions-mcp-bridge.md), [system tools](docs/specs/2026-11-01-phone-mcp-system-tools.md), [Mac](docs/specs/2026-11-02-macos-backend.md), [speech](docs/specs/2026-11-01-speech.md), [hub and Presence](docs/specs/2026-12-20-device-fabric.md).
- Sample policies: [phone](examples/demo-policy.toml), [system tools](examples/system-policy.toml), [Mac](examples/macos-policy.toml).
- [AGENTS.md](AGENTS.md): build and test commands, rules for changing the code.

## Help and feedback

- A question, an idea or something you built: [Discussions](https://github.com/Egoushka/tin/discussions).
- Something broken or a change you want: [open an issue](https://github.com/Egoushka/tin/issues/new/choose).
- A vulnerability: a [private advisory](https://github.com/Egoushka/tin/security/advisories/new), not a public issue.
- More in [SUPPORT.md](.github/SUPPORT.md).

## Licence

tin is MIT ([LICENSE](LICENSE)) except two folders under GPL-3.0: [android/kvaesitso](android/kvaesitso), the
[Kvaesitso](https://github.com/MM2-0/Kvaesitso) launcher engine vendored from upstream (patches listed in
[android/kvaesitso.patches](android/kvaesitso.patches)), and [android/home](android/home),
Tin Home, which is built on it ([android/home/LICENSE](android/home/LICENSE)).

<!-- readme:footer:start -->
---

<sub>Made by [Yehor Hrabovskyi](https://hrabovskyi.online) · [MIT licence](LICENSE).</sub>
<!-- readme:footer:end -->
