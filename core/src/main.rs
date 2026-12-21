use std::sync::Arc;
use tin_core::backend::{Backend, CmdBackend};
use tin_core::gate::Built;
use tin_core::mcp::{self, PolicySource, Server};
use tin_core::policy::{Decision, Policy};
use tin_core::macos::MacBackend;
use tin_core::transport;

const USAGE: &str = "usage:
  tin serve [--stdio] [--socket NAME] [--policy FILE]   serve MCP (default: HTTP on abstract socket @tin)
  tin list [--all] [--policy FILE]                      show tool names and what the policy decides (allow, approval,
                                                        refuse, deny)
  tin doctor [--policy FILE]                            print a paste-able report for a bug report (names, never values;
                                                        sends nothing); exit 1 when a check fails
  tin --version                                         print the version and commit
  tin probe [--socket NAME]                             GET /health over the socket, print the status
  tin shortcut BUNDLE_ID INTENT [--out DIR]             macOS: write the signed shortcut that runs one App Intent;
                                                        open it once to add it to Shortcuts
  tin hub --listen ADDR --token-file FILE [--mcp-listen ADDR] [--policy FILE]
                                                        one MCP endpoint for connected phone/Mac agents; --listen
                                                        accepts the outbound agent handshake (and HTTP /mcp when no
                                                        --mcp-listen is given), --mcp-listen serves only HTTP /mcp and
                                                        /health on a separate internal listener; routes phone__* and mac__*
                                                        tools, holds writes for approvals, grants short control leases
                                                        (lease__request); TIN_HUB_MCP_TOKEN in the environment requires
                                                        that bearer on HTTP /mcp
  tin agent [--hub ADDR] [--device NAME] [--token-file FILE] [--policy FILE] [--control-socket NAME]
                                                        connect this device's policy-filtered tools outbound to a hub;
                                                        falls back to [hub] url/device/token_file in the policy
  tin stop [--socket NAME]                              stop this device's active control leases locally

every command takes --platform android|macos (default: the one tin was built for).
defaults: --socket tin, --policy /data/local/tmp/tin/policy.toml on Android, ~/.config/tin/policy.toml on macOS
(missing file = deny everything)";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let value_opt = |name: &str| -> Option<String> {
        args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
    };
    let value = |name: &str, default: &str| -> String { value_opt(name).unwrap_or_else(|| default.to_string()) };
    let socket = value("--socket", "tin");
    let platform = value("--platform", if cfg!(target_os = "macos") { "macos" } else { "android" });
    let default_policy = match platform.as_str() {
        "macos" => format!("{}/.config/tin/policy.toml", std::env::var("HOME").unwrap_or_default()),
        _ => "/data/local/tmp/tin/policy.toml".to_string(),
    };
    let policy_path = value("--policy", &default_policy);
    let backend = || -> Result<Box<dyn Backend>, String> {
        match platform.as_str() {
            "android" => Ok(Box::new(CmdBackend { timeout_secs: 30 })),
            "macos" => Ok(Box::new(MacBackend::default())),
            other => Err(format!("--platform {other}: android or macos")),
        }
    };
    let result = match args.first().map(String::as_str) {
        Some("serve") => load_policy(&policy_path).and_then(|(policy, source)| {
            let approvals = policy.approvals.clone();
            let telemetry = policy.telemetry.clone();
            let presence_enabled = policy.presence.enabled;
            let mut server = Server::new(backend()?, policy).with_policy_source(source);
            if presence_enabled {
                match tin_core::presence::endpoint(&tin_core::presence::default_socket()) {
                    Ok(handle) => server = server.with_presence(handle),
                    Err(e) => eprintln!("tin: presence socket is unavailable, keeping it local: {e}"),
                }
            }
            if let Some(t) = &telemetry {
                match tin_core::telemetry::OtlpSink::new(&t.otlp_url, &t.service_name) {
                    Ok(sink) => server = server.with_telemetry(Arc::new(sink)),
                    Err(e) => eprintln!("tin: telemetry is off: {e}"),
                }
            }
            let mut gate_on = false;
            if let Some(a) = &approvals {
                match tin_core::gate::build(a)? {
                    Built::On(g) => {
                        server = server.with_gate(Arc::new(g));
                        gate_on = true;
                    }
                    Built::Off(reason) => {
                        eprintln!("tin: approvals gate is off, so writes are refused and reads still work: {reason}");
                        server = server.with_gate_off(reason);
                    }
                }
            }
            let server = Arc::new(server);
            if let Some(addr) = approvals.as_ref().filter(|_| gate_on).and_then(|a| a.callback_listen.clone()) {
                let listener = std::net::TcpListener::bind(&addr).map_err(|e| format!("bind {addr}: {e}"))?;
                eprintln!("tin: approvals callback on {addr}");
                let s = server.clone();
                std::thread::spawn(move || transport::serve_decisions(s, listener));
            }
            if flag("--stdio") {
                transport::serve_stdio(&server).map_err(|e| e.to_string())
            } else {
                let listener = transport::bind(&socket).map_err(|e| format!("bind @{socket}: {e}"))?;
                eprintln!("tin {}: serving MCP on @{socket}, policy {policy_path}", env!("CARGO_PKG_VERSION"));
                transport::serve_http(server, listener).map_err(|e| e.to_string())
            }
        }),
        Some("list") => load_policy(&policy_path).and_then(|(policy, _)| list(&*backend()?, &policy, flag("--all"))),
        Some("shortcut") => match (args.get(1), args.get(2)) {
            (Some(bundle), Some(intent)) if !bundle.starts_with("--") && !intent.starts_with("--") => {
                MacBackend::default().write_shortcut(bundle, intent, std::path::Path::new(&value("--out", "."))).map(|path| {
                    println!("{}", path.display());
                    eprintln!("tin: open it once and tap Add Shortcut: open {:?}", path.display().to_string());
                })
            }
            _ => Err(USAGE.to_string()),
        },
        Some("doctor") => backend().map(|backend| {
            let home = std::env::var("HOME").ok();
            let report = tin_core::doctor::run(&tin_core::doctor::Inputs { platform: &platform, policy_path: &policy_path, backend: &*backend, home: home.as_deref() });
            print!("{}", report.text);
            if !report.ok {
                std::process::exit(1);
            }
        }),
        Some("--version" | "version") => {
            println!("tin {} ({})", env!("CARGO_PKG_VERSION"), tin_core::doctor::COMMIT);
            Ok(())
        }
        Some("probe") => transport::probe(&socket).map(|code| println!("{code}")),
        Some("hub") => (|| -> Result<(), String> {
            let token = read_token(&value("--token-file", ""))?;
            let (policy, _) = load_policy(&policy_path)?;
            let callback = policy.approvals.as_ref().and_then(|a| a.callback_listen.clone());
            let gate = match &policy.approvals {
                Some(a) => match tin_core::gate::build(a)? {
                    Built::On(g) => Some(Arc::new(g)),
                    Built::Off(reason) => {
                        eprintln!("tin hub: approvals gate is off: {reason}");
                        None
                    }
                },
                None => None,
            };
            let mcp_token = std::env::var("TIN_HUB_MCP_TOKEN").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            if mcp_token.is_some() {
                eprintln!("tin hub: MCP HTTP bearer authentication is on");
            }
            let hub = Arc::new(tin_core::hub::Hub::new(policy, token, gate.clone()).with_mcp_token(mcp_token));
            if let (Some(addr), Some(g)) = (callback, gate) {
                let listener = std::net::TcpListener::bind(&addr).map_err(|e| format!("bind {addr}: {e}"))?;
                eprintln!("tin hub: approvals callback on {addr}");
                std::thread::spawn(move || tin_core::transport::serve_gate_decisions(g, listener));
            }
            let agent_addr = value("--listen", "127.0.0.1:8787");
            let mcp_addr = value_opt("--mcp-listen").filter(|s| !s.is_empty());
            if let Some(mcp_addr) = mcp_addr {
                let agents = hub.listen_agents(&agent_addr)?;
                let mcp = hub.listen_mcp(&mcp_addr)?;
                eprintln!(
                    "tin hub {}: agents on {agents}, MCP HTTP on {mcp}, policy {policy_path}",
                    env!("CARGO_PKG_VERSION")
                );
            } else {
                let bound = hub.listen(&agent_addr)?;
                eprintln!("tin hub {}: listening on {bound}, policy {policy_path}", env!("CARGO_PKG_VERSION"));
            }
            loop {
                std::thread::park();
            }
        })(),
        Some("agent") => (|| -> Result<(), String> {
            let (policy, _) = load_policy(&policy_path)?;
            let hub = policy.hub.clone();
            let hub_addr = value_opt("--hub")
                .or_else(|| hub.as_ref().map(|h| h.url.clone()))
                .filter(|s| !s.is_empty())
                .ok_or("agent: --hub HOST:PORT or a [hub] url in the policy is required")?;
            let token_file = value_opt("--token-file")
                .or_else(|| hub.as_ref().map(|h| h.token_file.clone()))
                .filter(|s| !s.is_empty())
                .ok_or("agent: --token-file FILE or a [hub] token_file in the policy is required")?;
            let default_device = if platform == "macos" { "mac" } else { "phone" };
            let device = value_opt("--device")
                .or_else(|| hub.as_ref().and_then(|h| h.device.clone()))
                .unwrap_or_else(|| default_device.to_string());
            let token = read_token(&token_file)?;
            let control_socket = value_opt("--control-socket").unwrap_or_else(|| tin_core::agent::CONTROL_SOCKET.to_string());
            let presence_enabled = policy.presence.enabled;
            let mut server = Server::new(backend()?, policy);
            if presence_enabled {
                match tin_core::presence::endpoint(&tin_core::presence::default_socket()) {
                    Ok(handle) => server = server.with_presence(handle),
                    Err(e) => eprintln!("tin agent: presence socket is unavailable, keeping it local: {e}"),
                }
            }
            let server = Arc::new(server);
            tin_core::agent::serve_forever(server, device, hub_addr, token, Some(control_socket))
        })(),
        Some("stop") => {
            let socket = value("--socket", tin_core::agent::CONTROL_SOCKET);
            tin_core::agent::stop_control(&socket).map(|n| println!("stopped {n} active lease(s)"))
        }
        _ => Err(USAGE.to_string()),
    };
    if let Err(e) = result {
        eprintln!("tin: {e}");
        std::process::exit(1);
    }
}

fn read_token(path: &str) -> Result<String, String> {
    if path.is_empty() {
        return Err("--token-file is required".into());
    }
    let token = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?.trim().to_string();
    if token.is_empty() {
        return Err(format!("{path}: token file is empty"));
    }
    Ok(token)
}

fn load_policy(path: &str) -> Result<(Policy, PolicySource), String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Policy::from_toml(&text).map(|p| (p, PolicySource::File(path.to_string()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("tin: no policy at {path}; every function is denied");
            Ok((Policy::default(), PolicySource::Missing(path.to_string())))
        }
        Err(e) => Err(format!("{path}: {e}")),
    }
}

fn list(backend: &dyn Backend, policy: &Policy, all: bool) -> Result<(), String> {
    use tin_core::policy::{SYSTEM, Subject};
    for v in backend.verbs() {
        let d = policy.decide_subject(&Subject { package: SYSTEM, id: v.name, read_only: Some(v.read_only) });
        if all || d != Decision::Deny {
            println!("{:<9} {:<50} {SYSTEM} {}", format!("{d:?}").to_lowercase(), v.tool_name(), v.name);
        }
    }
    for (name, f) in mcp::name_all(backend.functions()?) {
        let d = policy.decide(&f);
        if all || d != Decision::Deny {
            println!("{:<9} {name:<50} {} {}", format!("{d:?}").to_lowercase(), f.package, f.id);
        }
    }
    Ok(())
}
