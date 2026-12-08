---
title: "Configuration"
description: "Every tin command, flag and policy key: allow rules, the approvals table, telemetry, notifications and speech."
order: 20
section: "Reference"
---

tin has no environment variables. It is configured by command-line flags and one TOML policy file. The source is [core/src/main.rs](../../core/src/main.rs) and [core/src/policy.rs](../../core/src/policy.rs).

## Commands

| Command | What it does |
|---|---|
| `tin serve [--stdio] [--socket NAME] [--policy FILE]` | Serve MCP. HTTP on the abstract socket `@tin` by default, or stdin and stdout with `--stdio`. |
| `tin list [--all] [--policy FILE]` | Print each tool and the policy's verdict. Without `--all`, denied tools are hidden. |
| `tin probe [--socket NAME]` | Send `GET /health` over the socket and print the HTTP status. |
| `tin shortcut BUNDLE_ID INTENT [--out DIR]` | macOS: write the signed shortcut that runs one App Intent. Open it once to add it to Shortcuts. |

Every command takes `--platform android|macos`. The default is the platform tin was built for.

| Flag | Default |
|---|---|
| `--socket` | `tin` |
| `--policy` | `/data/local/tmp/tin/policy.toml` on Android, `~/.config/tin/policy.toml` on macOS |
| `--out` | `.` |

A missing policy file is not an error: tin prints `no policy at <path>; every function is denied` and serves nothing.

The MCP endpoint is `POST /mcp`. `GET /health` returns `{"ok":true}`. A request whose `Origin` or `Host` is not loopback gets 403, so a web page cannot drive it.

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

The `[approvals]` table says where held calls go. Without it, every call that needs approval is refused.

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
| `callback` | required | A prefix in the server's `APPROVALS_CALLBACK_ROUTES`, ending in `/`. tin appends `decision`. |
| `callback_listen` | none | `host:port` of a TCP listener that serves only `POST /approvals/decision`. |
| `wait_secs` | `50` | How long a call waits for a decision before it returns a ticket. |
| `ttl_secs` | `900` | How long a held call lives before it expires. |

The secrets stay in their own files. The policy file holds only paths. The approvals server is the separate [approvals](https://github.com/Egoushka/approvals) project.

A held call returns a ticket. The `approval__wait` tool, with that `ticket`, keeps waiting and returns the call's result once it ran.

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

## Sample policies

| File | Holds |
|---|---|
| [examples/demo-policy.toml](../../examples/demo-policy.toml) | One alarm that needs approval, one read-only function, one money function that stays refused. |
| [examples/system-policy.toml](../../examples/system-policy.toml) | The read tools, two write verbs and the `[approvals]` table. |
| [examples/macos-policy.toml](../../examples/macos-policy.toml) | The Mac read tools, the held write verbs and one intent. |
