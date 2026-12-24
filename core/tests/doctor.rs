//! `tin doctor` prints a report that is safe to paste, and its exit code follows its checks.

use std::path::Path;
use std::process::{Command, Output};
use tin_core::doctor::scrub;

const FAKES: &[&str] = &[
    "hunter2-fake-password",
    "ghp_FAKEFAKEFAKEFAKEFAKEFAKEFAKE0123",
    "sk-FAKEFAKEFAKEFAKEFAKE0123456789",
    "100.64.7.9",
    "192.168.44.12",
    "box.example.ts.net",
    "nickel-private-host",
    "s3cr3t-home-user",
];

fn tin(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tin"))
        .args(args)
        .env_clear()
        .env("HOME", dir)
        .env("GITHUB_TOKEN", FAKES[1])
        .env("OPENAI_API_KEY", FAKES[2])
        .env("TIN_FAKE_PASSWORD", FAKES[0])
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn home(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("tin-doctor-{name}-{}-s3cr3t-home-user", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn assert_clean(report: &str, home: &Path) {
    for fake in FAKES {
        assert!(!report.contains(fake), "the report leaks {fake}:\n{report}");
    }
    assert!(!report.contains(&home.display().to_string()), "the report leaks the home path:\n{report}");
}

#[test]
fn report_has_its_four_sections_and_passes_on_a_good_policy() {
    let dir = home("good");
    let policy = dir.join("policy.toml");
    std::fs::write(&policy, "[[allow]]\npackage = \"system\"\nfunction = \"memory\"\n").unwrap();
    let out = tin(&dir, &["doctor", "--platform", "macos", "--policy", policy.to_str().unwrap()]);
    let text = stdout(&out);
    for section in ["## Tool", "## Platform", "## Configuration", "## Checks"] {
        assert!(text.contains(section), "missing {section}:\n{text}");
    }
    assert!(text.contains("- commit: "), "{text}");
    assert!(out.status.success(), "{text}");
    assert_clean(&text, &dir);
}

#[test]
fn planted_secrets_in_env_and_config_never_reach_the_report() {
    let dir = home("leak");
    let policy = dir.join("policy.toml");
    let body = format!(
        "[[allow]]\npackage = \"system\"\nfunction = \"memory\"\n\n[approvals]\nurl = \"http://admin:{}@{}:8080/\"\ntoken_file = \"{}/{}\"\nkey_file = \"{}/key\"\ncallback = \"/cb/\"\ncallback_listen = \"{}:9000\"\n\n[telemetry]\notlp_url = \"http://{}:4318/v1/traces\"\n",
        FAKES[0], FAKES[3], dir.display(), FAKES[1], dir.display(), FAKES[4], FAKES[5]
    );
    std::fs::write(&policy, body).unwrap();
    let out = tin(&dir, &["doctor", "--platform", "macos", "--policy", policy.to_str().unwrap()]);
    let text = stdout(&out);
    assert_clean(&text, &dir);
    assert_eq!(out.status.code(), Some(1), "the unreadable approvals files are a failure:\n{text}");
    assert!(text.contains("approvals token_file: fail"), "{text}");
}

#[test]
fn a_policy_that_does_not_parse_fails_without_quoting_the_file() {
    let dir = home("parse");
    let policy = dir.join("policy.toml");
    std::fs::write(&policy, format!("[[allow]]\npackage = \"system\"\nfunction = \"{}\"\nbogus_field = \"{}\"\n", FAKES[1], FAKES[0])).unwrap();
    let out = tin(&dir, &["doctor", "--platform", "macos", "--policy", policy.to_str().unwrap()]);
    let text = stdout(&out);
    assert_clean(&text, &dir);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("policy: fail"), "{text}");
}

#[test]
fn a_missing_policy_is_the_deny_everything_default_not_a_failure() {
    let dir = home("missing");
    let policy = dir.join("nope.toml");
    let out = tin(&dir, &["doctor", "--platform", "macos", "--policy", policy.to_str().unwrap()]);
    assert!(out.status.success(), "{}", stdout(&out));
}

#[test]
fn version_names_the_tool() {
    let dir = home("version");
    let out = tin(&dir, &["--version"]);
    assert!(out.status.success());
    assert!(stdout(&out).starts_with("tin "));
}

#[test]
fn scrub_removes_every_class_the_brief_names() {
    let text = "read /home/ann/.config/tin/policy.toml, Bearer abc123def456, https://u:pw@box.lab:8443/x, 10.1.2.3, 172.20.0.1, 100.100.1.1, http://nickel:80, a.ts.net, http://example.com/x, 8.8.8.8, fd7a:115c:a1e0::1234, http://[fd00::5]:8787/x, head:fe80::1c2b:3aff:fe4d:5e6f., 2606:4700::1111, ::ffff:192.168.9.9, fd12::7: refused, db:fd00::9, cannot reach 10.9.8.7. or nas.lab, fd44::: refused, dial myhost:8787: refused, dial tcp:otherhost:22, dial localhost:7381, 2a00:1450::1, 2001:db8::a:1";
    let s = scrub(text, Some("/home/ann"));
    for gone in ["/home/ann", "abc123def456", "u:pw", "box.lab", "10.1.2.3", "172.20.0.1", "100.100.1.1", "nickel", "a.ts.net", "fd7a:115c", "fd00::5", "fe80::1c2b", "192.168.9.9", "fd12::7", "fd00::9", "10.9.8.7", "nas.lab", "fd44::", "myhost", "otherhost"] {
        assert!(!s.contains(gone), "{gone} survived: {s}");
    }
    assert!(s.contains("~/.config/tin/policy.toml"), "{s}");
    assert!(s.contains("example.com") && s.contains("8.8.8.8"), "public names stay: {s}");
    assert!(s.contains("2606:4700::1111") && s.contains("2a00:1450::1") && s.contains("2001:db8::a:1"), "public addresses stay: {s}");
    assert!(s.contains("localhost:7381"), "{s}");
}
