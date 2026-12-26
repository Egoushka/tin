//! `tin doctor`: one paste-able markdown report for a bug report. It prints setting names and whether they are set,
//! never their values, and scrubs what is left (home path, token-shaped strings, credentials in URLs, private
//! addresses and non-public host names) before it prints. It sends nothing anywhere: no network call is made.

use crate::backend::Backend;
use crate::policy::{Decision, Policy, SYSTEM, Subject};
use std::fmt::Write;

pub const COMMIT: &str = env!("TIN_COMMIT");

pub struct Report {
    pub text: String,
    pub ok: bool,
}

pub struct Inputs<'a> {
    pub platform: &'a str,
    pub policy_path: &'a str,
    pub backend: &'a dyn Backend,
    /// The home directory, shown as `~`.
    pub home: Option<&'a str>,
}

pub fn run(i: &Inputs) -> Report {
    let mut checks: Vec<(&str, Result<String, String>)> = Vec::new();
    let mut config: Vec<(&str, bool)> = Vec::new();

    let text = std::fs::read_to_string(i.policy_path);
    let mut policy: Option<Policy> = None;
    config.push(("policy file", text.is_ok()));
    checks.push((
        "policy",
        match text {
            Ok(t) => match Policy::from_toml(&t) {
                Ok(p) => {
                    let rules = p.allow.len() + p.approval.len();
                    policy = Some(p);
                    Ok(format!("loaded, {rules} rule(s)"))
                }
                // The first line names the position; the lines after it quote the file.
                Err(e) => Err(e.lines().next().unwrap_or("could not be parsed").to_string()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Ok("no policy file, so every function is denied (the default)".into())
            }
            Err(e) => Err(format!("policy file is unreadable: {}", e.kind())),
        },
    ));

    let functions = i.backend.functions();
    let verbs = i.backend.verbs();
    checks.push((
        "backend",
        match &functions {
            Ok(f) => Ok(format!("{} app function(s), {} system verb(s)", f.len(), verbs.len())),
            Err(e) => Err(format!("listing app functions failed: {}", e.lines().next().unwrap_or("no detail"))),
        },
    ));

    let default = Policy::default();
    let p = policy.as_ref().unwrap_or(&default);
    config.push(("[[allow]] / [[approval]] rules", !p.allow.is_empty() || !p.approval.is_empty()));
    config.push(("[approvals]", p.approvals.is_some()));
    if let Some(a) = &p.approvals {
        config.push(("[approvals] url", !a.url.is_empty()));
        config.push(("[approvals] token_file", !a.token_file.is_empty()));
        config.push(("[approvals] key_file", !a.key_file.is_empty()));
        config.push(("[approvals] key_hex", a.key_hex));
        config.push(("[approvals] callback_listen", a.callback_listen.is_some()));
    }
    config.push(("[speech] enabled", p.speech.enabled));
    config.push(("[presence] enabled", p.presence.enabled));
    config.push(("[notifications] show_codes", !p.notifications.show_codes.is_empty()));
    config.push(("[telemetry]", p.telemetry.is_some()));
    config.push(("[hub]", p.hub.is_some()));
    if let Some(h) = &p.hub {
        config.push(("[hub] url", !h.url.is_empty()));
        config.push(("[hub] token_file", !h.token_file.is_empty()));
    }

    if policy.is_some() && functions.is_ok() {
        let listed: Vec<Subject> = verbs
            .iter()
            .map(|v| Subject { package: SYSTEM, id: v.name, read_only: Some(v.read_only) })
            .chain(functions.iter().flatten().map(Subject::from))
            .collect();
        let stray = p.allow.iter().chain(&p.approval).filter(|r| !listed.iter().any(|s| r.matches(s))).count();
        checks.push((
            "rules",
            if stray == 0 {
                Ok("every rule matches a function on this machine".into())
            } else {
                Err(format!("{stray} rule(s) match no function here (check the spelling and that the app is installed)"))
            },
        ));
    }

    let readable = |path: &str| std::fs::File::open(path).is_ok();
    if let Some(a) = &p.approvals {
        for (name, path) in [("approvals token_file", &a.token_file), ("approvals key_file", &a.key_file)] {
            checks.push((name, if readable(path) { Ok("readable".into()) } else { Err("missing or unreadable".into()) }));
        }
    } else if let Some(f) = functions.as_ref().ok().map(|f| f.iter().filter(|f| p.decide(f) == Decision::Approval).count()).filter(|n| *n > 0) {
        checks.push(("approvals", Err(format!("{f} function(s) need an approval tap but there is no [approvals] table, so calls to them are refused"))));
    }
    if let Some(h) = &p.hub
        && !h.token_file.is_empty()
    {
        checks.push(("hub token_file", if readable(&h.token_file) { Ok("readable".into()) } else { Err("missing or unreadable".into()) }));
    }

    let ok = checks.iter().all(|(_, c)| c.is_ok());
    let mut out = String::new();
    let _ = writeln!(out, "## Tool\n\n- name: tin\n- version: {}\n- commit: {COMMIT}\n", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(
        out,
        "## Platform\n\n- os: {}\n- arch: {}\n- runtime: native Rust binary, {} backend\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        i.platform
    );
    let _ = writeln!(out, "## Configuration\n");
    for (name, set) in &config {
        let _ = writeln!(out, "- {name}: {}", if *set { "set" } else { "not set" });
    }
    let _ = writeln!(out, "\n## Checks\n");
    for (name, c) in &checks {
        let (state, detail) = match c {
            Ok(d) => ("ok", d),
            Err(d) => ("fail", d),
        };
        let _ = writeln!(out, "- {name}: {state}: {}", scrub(detail, i.home));
    }
    let _ = writeln!(out, "\nResult: {}", if ok { "all checks passed" } else { "a check failed" });
    Report { text: out, ok }
}

/// Removes what must not reach a bug report from text that came from the machine.
pub fn scrub(text: &str, home: Option<&str>) -> String {
    let mut s = text.to_string();
    if let Some(h) = home.map(|h| h.trim_end_matches('/')).filter(|h| !h.is_empty()) {
        s = s.replace(h, "~");
    }
    s = crate::redact::redact(&mask_private_ipv6(&strip_url_credentials(&s)));
    mask_hosts(&s)
}

fn strip_url_credentials(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail.find(|c: char| c == '/' || c.is_whitespace() || matches!(c, '"' | '\'' | '?' | '#')).unwrap_or(tail.len());
        let authority = &tail[..end];
        match authority.rfind('@') {
            Some(i) => out.push_str(&authority[i + 1..]),
            None => out.push_str(authority),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn is_host_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '-')
}

/// Masks private IPv4 addresses, `.lab` / `.ts.net` style names and names with no dot used as a URL host or before a port.
fn mask_hosts(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let start = rest.find(is_host_char).unwrap_or(rest.len());
        let (gap, tail) = rest.split_at(start);
        out.push_str(gap);
        if tail.is_empty() {
            break;
        }
        let end = tail.find(|c: char| !is_host_char(c)).unwrap_or(tail.len());
        let token = &tail[..end];
        // A full stop that ends a sentence is not part of the name or address.
        let name = token.trim_end_matches('.');
        if is_private_ipv4(name) {
            out.push_str("[private-address]");
        } else if is_private_name(name) || is_bare_host(name, gap, &tail[end..]) {
            out.push_str("[private-host]");
        } else {
            out.push_str(name);
        }
        out.push_str(&token[name.len()..]);
        rest = &tail[end..];
    }
    out
}

/// A name with no dot that is used as a host: after `://`, or before a port (`myhost:8787`).
fn is_bare_host(name: &str, before: &str, after: &str) -> bool {
    if name.is_empty() || name.contains('.') || name == "localhost" {
        return false;
    }
    // A short hex word after a colon is a group of an IPv6 address (`2001:db8::a:1`), not a host.
    let group = before.ends_with(':') && name.len() <= 4 && name.chars().all(|c| c.is_ascii_hexdigit());
    before.ends_with("://") || (!group && name.contains(|c: char| c.is_ascii_alphabetic()) && starts_with_port(after))
}

/// `:<port>` and nothing that would make it a group of an IPv6 address.
fn starts_with_port(text: &str) -> bool {
    let Some(rest) = text.strip_prefix(':') else {
        return false;
    };
    let after = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    let mut next = after.chars();
    let ends_there = match next.next() {
        Some(':') => !next.next().is_some_and(|c| c == ':' || c.is_ascii_hexdigit()),
        Some(c) => !c.is_ascii_alphanumeric(),
        None => true,
    };
    ends_there && rest[..rest.len() - after.len()].parse::<u16>().is_ok()
}

/// Masks IPv6 addresses that are not public. Runs before `redact`, which would split an address at its colons.
fn mask_private_ipv6(text: &str) -> String {
    let is_address_char = |c: char| c.is_ascii_hexdigit() || matches!(c, ':' | '.');
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let start = rest.find(is_address_char).unwrap_or(rest.len());
        let (gap, tail) = rest.split_at(start);
        out.push_str(gap);
        let end = tail.find(|c: char| !is_address_char(c)).unwrap_or(tail.len());
        let (mut run, after) = tail.split_at(end);
        // The end of a word such as `head:` is hex too; it is not part of the address.
        if out.ends_with(|c: char| c.is_ascii_alphanumeric())
            && let Some(colon) = run.find(':')
        {
            out.push_str(&run[..colon]);
            run = &run[colon..];
        }
        // A single colon or a full stop around the address is punctuation.
        let lead = usize::from(run.starts_with(':') && !run.starts_with("::"));
        let mut address = run[lead..].trim_end_matches('.');
        if address.ends_with(":::") || (address.ends_with(':') && !address.ends_with("::")) {
            address = &address[..address.len() - 1];
        }
        // A label that is itself hex (`db:fd00::5`) reads as the address's first group, so try without it too.
        let from = if is_private_ipv6(address) {
            Some(0)
        } else {
            address.find(':').map(|colon| colon + 1).filter(|&from| is_private_ipv6(&address[from..]))
        };
        match from {
            Some(from) => {
                out.push_str(&run[..lead + from]);
                out.push_str("[private-address]");
                out.push_str(&run[lead + address.len()..]);
            }
            None => out.push_str(run),
        }
        rest = after;
    }
    out
}

/// Unique-local (which holds the tailnet range), link-local, or a mapped private IPv4 address.
fn is_private_ipv6(token: &str) -> bool {
    let Ok(ip) = token.parse::<std::net::Ipv6Addr>() else {
        return false;
    };
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_private_ipv4(&v4.to_string());
    }
    let head = ip.segments()[0];
    head & 0xfe00 == 0xfc00 || head & 0xffc0 == 0xfe80
}

fn is_private_name(token: &str) -> bool {
    let t = token.to_ascii_lowercase();
    [".lab", ".ts.net", ".local", ".lan", ".internal", ".home.arpa", ".corp"].iter().any(|s| t.ends_with(s))
}

fn is_private_ipv4(token: &str) -> bool {
    let parts: Vec<u8> = token.split('.').filter_map(|p| p.parse().ok()).collect();
    if parts.len() != 4 || token.split('.').count() != 4 {
        return false;
    }
    match (parts[0], parts[1]) {
        (10, _) | (192, 168) | (169, 254) => true,
        (172, b) => (16..=31).contains(&b),
        (100, b) => (64..=127).contains(&b),
        _ => false,
    }
}
