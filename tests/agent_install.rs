#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn installer_registers_both_clients_and_preserves_a_custom_skill() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let skills = root.join("skills");
    for client in ["codex", "opencode"] {
        let skill = if client == "opencode" {
            root.join("config/opencode/skills/cargo-mcp/SKILL.md")
        } else {
            skills.join("cargo-mcp/SKILL.md")
        };
        let shim = root.join(client);
        fs::write(&shim, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
        let install = || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-mcp"));
            command
                .args(["agent", "install", client, "--root"])
                .arg(root)
                .env("PATH", root);
            if client == "opencode" {
                command
                    .env_remove("CARGO_MCP_SKILLS_DIR")
                    .env("XDG_CONFIG_HOME", root.join("config"));
            } else {
                command.env("CARGO_MCP_SKILLS_DIR", &skills);
            }
            command.output().unwrap()
        };
        let output = install();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let prefix = if client == "opencode" {
            "mcp\nadd\ncargo-mcp-local\n--global\n--\n"
        } else {
            "mcp\nadd\ncargo-mcp-local\n--\n"
        };
        assert!(stdout.starts_with(prefix), "{stdout}");
        assert!(stdout.contains(&format!(
            "--root\n{}\n",
            root.canonicalize().unwrap().display()
        )));
        assert_eq!(
            fs::read_to_string(&skill).unwrap(),
            include_str!("../skills/cargo-mcp/SKILL.md")
        );
        assert!(install().status.success());
    }
    let skill = skills.join("cargo-mcp/SKILL.md");
    fs::write(&skill, "custom skill").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-mcp"))
        .args(["agent", "install", "codex", "--root"])
        .arg(root)
        .env("PATH", root)
        .env("CARGO_MCP_SKILLS_DIR", &skills)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(fs::read_to_string(&skill).unwrap(), "custom skill");

    let forced = Command::new(env!("CARGO_BIN_EXE_cargo-mcp"))
        .args(["agent", "install", "codex", "--force", "--root"])
        .arg(root)
        .env("PATH", root)
        .env("CARGO_MCP_SKILLS_DIR", &skills)
        .output()
        .unwrap();
    assert!(forced.status.success(), "{forced:?}");
    assert_eq!(
        fs::read_to_string(&skill).unwrap(),
        include_str!("../skills/cargo-mcp/SKILL.md")
    );
    let backups: Vec<_> = fs::read_dir(skill.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("SKILL.md.bak.")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read_to_string(&backups[0]).unwrap(), "custom skill");
}
