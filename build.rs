use std::process::Command;

fn git_output(args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
}

fn git_revision() -> Option<String> {
    let root = std::fs::canonicalize(git_output(&["rev-parse", "--show-toplevel"])?).ok()?;
    let manifest = std::fs::canonicalize(std::env::var_os("CARGO_MANIFEST_DIR")?).ok()?;
    if root != manifest {
        return None;
    }
    track_git_refs();
    valid_revision(git_output(&["rev-parse", "HEAD"])?)
}

fn track_git_refs() {
    for name in ["HEAD", "packed-refs"] {
        if let Some(path) = git_output(&["rev-parse", "--git-path", name]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(reference) = git_output(&["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git_output(&["rev-parse", "--git-path", &reference])
    {
        println!("cargo:rerun-if-changed={path}");
    }
}

fn valid_revision(revision: String) -> Option<String> {
    if matches!(revision.len(), 40 | 64) && revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Some(revision)
    } else {
        None
    }
}

fn main() {
    if let Some(revision) = git_revision() {
        println!("cargo:rustc-env=CARGO_MCP_REVISION={revision}");
    }
    use sha2::{Digest, Sha256};
    let skill = include_bytes!("skills/cargo-mcp/SKILL.md");
    println!("cargo:rerun-if-changed=skills/cargo-mcp/SKILL.md");
    let fingerprint: String = Sha256::digest(skill)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    println!("cargo:rustc-env=CARGO_MCP_SKILLS_FINGERPRINT={fingerprint}");
    let output = build_stamp().expect("could not run the UTC date command");
    assert!(output.status.success(), "UTC date command failed");
    let date = String::from_utf8(output.stdout).expect("date must be UTF-8");
    println!("cargo:rustc-env=CARGO_MCP_BUILD_DATE={}", date.trim());
}

#[cfg(not(windows))]
fn build_stamp() -> std::io::Result<std::process::Output> {
    Command::new("date")
        .args(["-u", "+%Y.%m.%d.%H.%M"])
        .output()
}

#[cfg(windows)]
fn build_stamp() -> std::io::Result<std::process::Output> {
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[DateTime]::UtcNow.ToString('yyyy.MM.dd.HH.mm', [Globalization.CultureInfo]::InvariantCulture)",
        ])
        .output()
}
