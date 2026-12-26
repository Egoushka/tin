---
title: "Quickstart"
description: "Install tin on an Android phone or a Mac, serve it, and list the tools your policy lets an agent use."
order: 2
section: "Get started"
---

This page gets one working result. On Android that is a tool list from the phone and one alarm. On a Mac it is the output of `tin list --all`.

## Requirements

- Android: a phone on Android 16 or later with USB debugging on, and [Shizuku](https://github.com/RikkaApps/Shizuku/releases) installed and running.
- A Mac or Linux computer with `adb`.
- To build from source: Rust (the crate uses edition 2024, so a current stable toolchain), the Android NDK, and JDK 17 or later. `./scripts/build.sh` reads the NDK path from `ANDROID_NDK_HOME`.
- `uv`, for the acceptance script.

## Install on Android

There are two routes. Use the release if you do not want to build.

### Install a release

Install `tin-release.apk` (labelled `tin-<version>.apk`) from the [latest release](https://github.com/Egoushka/tin/releases/latest) with `adb install`. The release is signed with the same key as the Tin Home launcher app. A debug build has another signer, so uninstall one before you install the other.

### Build from source

```bash title="Build the debug APK"
rustup target add aarch64-linux-android
./scripts/build.sh
adb install android/app/build/outputs/apk/debug/app-debug.apk
```

`build.sh` cross-compiles the Rust core to `libtin.so`, packs it into the APK, and runs Gradle. Set `BUILD_TYPE=release` for a release APK.

## Start it

```bash title="Push a policy and start the service"
adb shell "$(adb shell pm path moe.shizuku.privileged.api | sed 's/package://; s/base.apk//')lib/arm64/libshizuku.so"
adb shell mkdir -p /data/local/tmp/tin
adb push examples/demo-policy.toml /data/local/tmp/tin/policy.toml
adb shell am start -n io.github.egoushka.tin/.MainActivity
adb forward tcp:7381 localabstract:tin
```

The first command starts Shizuku. When tin opens, tap Allow in Shizuku's dialog. tin's service then copies the binary to `/data/local/tmp/tin/bin/tin` and keeps `tin serve` running.

## Check it

Point an MCP client at `http://127.0.0.1:7381/mcp`. It is a `POST` with `Content-Type: application/json`. Or run the acceptance script with the phone unlocked:

```bash title="List the tools and set one alarm"
uv run scripts/accept.py --policy demo --alarm 13:37
```

You know it worked when the script lists the tools your policy allows. With the demo policy the alarm call waits for an approval, so without an `[approvals]` table the script checks that the call is refused. See [Configuration](configuration.md#approvals).

You can also test the socket without an MCP client:

```bash title="Without the app"
adb shell /data/local/tmp/tin/bin/tin serve --stdio
adb shell /data/local/tmp/tin/bin/tin list --all
```

`tin list --all` prints each tool, what the policy decides for it (`allow`, `approval`, `refuse` or `deny`), the package and the function id.

## Install on a Mac

```bash title="Build and list"
cargo build
mkdir -p ~/.config/tin && cp examples/macos-policy.toml ~/.config/tin/policy.toml
./target/debug/tin list --all
```

You know it worked when `tin list --all` prints App Intents and system verbs with a verdict for each. An MCP client runs `target/debug/tin serve --stdio`.

To call an App Intent you write a shortcut for it and add it once by hand:

```bash title="Write the shortcut for one intent"
./target/debug/tin shortcut com.sindresorhus.Week-Number GetWeekNumberIntent --out .
open "tin com.sindresorhus.Week-Number.GetWeekNumberIntent.shortcut"
```

Tap Add Shortcut when Shortcuts opens.

## Next

- Allow more tools: [Configuration](configuration.md).
- See every tool: [Tools](tools.md).
- Something failed: [Troubleshooting](troubleshooting.md).
