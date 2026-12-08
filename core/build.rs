//! Records the commit the binary was built from, for `tin doctor` and `tin --version`. A build outside a git checkout
//! (a source tarball) reads TIN_COMMIT, or says "unknown".
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=TIN_COMMIT");
    if let Ok(out) = Command::new("git").args(["rev-parse", "--git-path", "HEAD"]).output() {
        if out.status.success() {
            println!("cargo:rerun-if-changed={}", String::from_utf8_lossy(&out.stdout).trim());
        }
    }
    let commit = std::env::var("TIN_COMMIT")
        .ok()
        .filter(|c| !c.trim().is_empty())
        .or_else(|| {
            let out = Command::new("git").args(["rev-parse", "--short", "HEAD"]).output().ok()?;
            out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        })
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=TIN_COMMIT={commit}");
}
