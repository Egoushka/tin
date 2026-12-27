---
title: "Configuration"
description: "Every tin command, flag and policy key: allow rules, the approvals table, telemetry, notifications, speech and Presence."
order: 20
section: "Reference"
---

tin has no environment variables. It is configured by command-line flags and one TOML policy file. The source is [core/src/main.rs](../../core/src/main.rs) and [core/src/policy.rs](../../core/src/policy.rs).

## Commands

| Command | What it does |
|---|---|
| `tin serve [--stdio] [--socket NAME] [--policy FILE]` | Serve MCP. HTTP on the abstract socket `@tin` by default, or stdin and stdout with `--stdio`. |
| `tin list [--all] [--policy FILE]` | Print each tool and the policy's verdict. Without `--all`, denied tools are hidden. |
| `tin hub --listen ADDR --token-file FILE [--mcp-listen ADDR] [--policy FILE]` | One MCP endpoint for outbound phone and Mac agents; exposes `<device>__*` tools, holds writes for approval and grants control leases. `--mcp-listen` puts MCP HTTP on its own listener, away from the agent port. |
| `tin agent [--hub ADDR] [--device NAME] [--token-file FILE] [--policy FILE] [--control-socket NAME]` | Connect this device outbound to a hub. Without flags it reads `[hub]` from the policy. |
| `tin stop [--socket NAME]` | Stop this device's active control leases locally over the agent control socket (`tin-agent`). |
| `tin probe [--socket NAME]` | Send `GET /health` over the socket and print the HTTP status. |
| `tin shortcut BUNDLE_ID INTENT [--out DIR]` | macOS: write the signed shortcut that runs one App Intent. Open it once to add it to Shortcuts. |

Every command takes `--platform android|macos`. The default is the platform tin was built for.

| Flag | Default |
|---|---|
| `--socket` | `tin` |
| `--policy` | `/data/local/tmp/tin/policy.toml` on Android, `~/.config/tin/policy.toml` on macOS |
| `--listen` | `127.0.0.1:8787` |
| `--mcp-listen` | none: HTTP shares `--listen`; when set, `/mcp` and `/health` are served only there and `--listen` accepts only agent hellos |
| `--device` | `phone` on Android, `mac` on macOS |

A missing policy file is not an error: tin prints `no policy at <path>; every function is denied` and serves nothing.

The MCP endpoint is `POST /mcp`. `GET /health` returns `{"ok":true}`. On the local phone/Mac socket, a request whose `Origin` or `Host` is not loopback gets 403, so a web page cannot drive it. On hub HTTP, an IP-literal `Host` or a single-label container name (`tin:8789`) is also accepted; dotted DNS names and foreign `Origin` values still get 403.

## Allow rules

A tool is listed only when a rule names it. The policy file rejects unknown keys.

```toml title="policy.toml"
[[allow]]
package = "com.android.settings"
function = "getBatteryDeviceState"
read_only = true

[[allow]]
package = "system"
function = "notifications"
```

| Key | Meaning |
|---|---|
| `package` | An app package, or `system` for tin's own tools. |
| `function` | A function id exactly as `tin list --all` prints it, or `*` for every function of the package. For `system`, the verb name. |
| `read_only` | `true` runs the call at once. Only for app functions that change nothing. Default `false`: the call is held for approval. |

`[[approval]]` takes the same keys and always holds the call.

Setting `read_only` on a `system` rule is an error. System tools know whether they change state, and writes always wait for a tap.

The verdicts `tin list` prints:

| Verdict | Meaning |
|---|---|
| `allow` | Listed and run at once. |
| `approval` | Listed. A call waits for a tap in the approvals app. |
| `refuse` | Listed with a "never runs" note. A money function: a call is refused before it reaches the backend. |
| `deny` | Not listed, not callable. |

## Approvals

The `[approvals]` table says where held calls go. Without it, every call that needs approval is refused. [approve.py](../../examples/pretend-phone/approve.py) is a small server that asks in your terminal; the requests it answers are in the [reference](../reference.md#approve-calls-yourself).

```toml title="policy.toml"
[approvals]
url = "http://<approvals-host>:<port>"
source = "tin"
token_file = "/data/local/tmp/tin/approvals.token"
key_file = "/data/local/tmp/tin/approvals.key"
callback = "https://tin.phone.invalid/approvals/"
callback_listen = "<phone-address>:7382"
```

| Key | Default | Meaning |
|---|---|---|
| `url` | required | Base URL of the approvals server. `http://`: tin has no TLS, so use a private network. |
| `source` | `tin` | The source name registered on the server. |
| `token_file` | required | File with the server's token for this source. Keep it mode 600. |
| `key_file` | required | File with `APPROVAL_HMAC_KEY`, which signs decisions. At least 32 bytes after trimming. |
| `key_hex` | `false` | `key_file` holds hex text to decode to the raw key bytes, e.g. a per-source HKDF key from approvals. |
| `callback` | required | A prefix in the server's `APPROVALS_CALLBACK_ROUTES`, ending in `/`. tin appends `decision`. |
| `callback_listen` | none | `host:port` of a TCP listener that serves only `POST /approvals/decision`. |
| `wait_secs` | `50` | How long a call waits for a decision before it returns a ticket. |
| `ttl_secs` | `900` | How long a held call lives before it expires. |

The secrets stay in their own files. The policy file holds only paths. The approvals server is a separate service that you run; the author's own is not published.

A held call returns a ticket. The `approval__wait` tool, with that `ticket`, keeps waiting and returns the call's result once it ran.

## Hub and device agents

One hub lets MCP clients reach a phone and a Mac under one policy. Each device dials the hub outbound; the hub exposes its tools as `phone__*` and `mac__*`, gates writes and can grant a short control lease after one approval. The device re-checks its own policy, so the hub cannot widen it.

```toml title="policy.toml"
[hub]
url = "<hub-host>:8787"
device = "phone"                                 # default: phone on Android, mac on macOS
token_file = "/data/local/tmp/tin/hub.token"      # the shared hub token, mode 600
```

The hub has two roles, and `--mcp-listen ADDR` puts them on separate listeners. `--listen ADDR` takes the outbound
device connections: each device sends the JSON `hello` handshake, and anything that is not a JSON object is closed
without an HTTP answer. `--mcp-listen ADDR` serves only MCP streamable HTTP (`POST /mcp`) and `GET /health`; put it
somewhere only the gateway or probe can reach (`0.0.0.0:8789` inside a container, never published on the tailnet) and
point agentgateway at `http://<container>:8789/mcp`. Without `--mcp-listen`, the one `--listen` port serves both roles
for local use. HTTP requests must come from `127.0.0.1`/`localhost`, an IP-literal Host, or a single-label container
name, and a foreign `Origin` is refused with 403. Put the agent port on the tailnet; keep the MCP listener internal.
Set `TIN_HUB_MCP_TOKEN` in the hub process environment to require `Authorization: Bearer <token>` on HTTP `/mcp`;
agentgateway sends it as `backendAuth`. Device agents still authenticate with the device token in their `hello`
handshake.

On the phone the tin app reads `[hub]` from the policy and starts `tin agent` beside `tin serve` automatically; the Stop control leases button and `tin stop` cancel active leases locally. On a Mac run `tin agent` (it reads `[hub]`) or list the device in the hub's own policy with `[[allow]] package = "phone"` / `package = "mac"` rules naming the verb. The hub token lives in its own file, never in the policy.

## Notifications

```toml title="policy.toml"
[notifications]
show_codes = ["com.example.app"]
```

`system__notifications` masks one-time codes as `[code]` and counts them in `codes_masked`. `show_codes` lists the packages whose notifications keep their codes. Default: none.

## Telemetry

```toml title="policy.toml"
[telemetry]
otlp_url = "http://<collector-host>:4318/v1/traces"
service_name = "tin"
```

With this table, tin sends one OpenTelemetry span per tool call to an OTLP/HTTP collector. Spans carry no arguments and no results. Without the table telemetry is off. If the endpoint is invalid, tin prints `telemetry is off: <reason>` and keeps serving. `service_name` defaults to `tin`.

## Speech

```toml title="policy.toml"
[speech]
enabled = true
```

Lists the speech tools. Default `false`, because an agent with them can switch on the microphone. The phone also needs the model pushed with `./scripts/speech-push-model.sh` and the mic permission granted in the tin app.

## Presence

```toml title="policy.toml"
[presence]
enabled = true
```

Lists the `presence__*` tools: presets, templates and prompts rendered by the tin app. Default `false`.

`tin serve` and `tin agent` share one Presence state on the abstract socket `@tin-presence`; the app polls the
render plan and sends owner answers through `TinService` (a Shizuku binder), so another app cannot answer a prompt
and no MCP tool can forge an owner event. Reduced motion, DND and dark/light are read on every poll and applied live:
reduced motion makes transitions instant and disables haptics, DND suppresses `ambient`/`signal` presences while
keeping prompts static and silent, and the renderer uses the Living Bento palette in light or dark. `intent = "scene"`
accepts a bounded declarative vector scene (no scripts; palette tokens resolve live, springs sample to finite
keyframes) drawn by the app's `PresenceScene` renderer.

## Sample policies

| File | Holds |
|---|---|
| [examples/demo-policy.toml](../../examples/demo-policy.toml) | One alarm that needs approval, one read-only function, one money function that stays refused. |
| [examples/system-policy.toml](../../examples/system-policy.toml) | The read tools, two write verbs, an optional `[presence]` table and the `[approvals]` table. |
| [examples/macos-policy.toml](../../examples/macos-policy.toml) | The Mac read tools, the held write verbs and one intent. |
