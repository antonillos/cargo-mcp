#![cfg(unix)]

use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn repeated_install_extends_the_existing_registration() {
    for (client, file, source) in [
        (
            "codex",
            "config.toml",
            r#"[mcp_servers.cargo-mcp]
command = "/old/cargo-mcp"
args = ["--root", "/existing"]
enabled = false
env = { LLVM_COV = "/custom" }
"#,
        ),
        (
            "opencode",
            "opencode/opencode.json",
            r#"{"mcp":{"cargo-mcp":{"type":"local","command":["/old/cargo-mcp","--root","/existing"],"environment":{"LLVM_COV":"/custom"}}}}"#,
        ),
        (
            "opencode",
            "opencode/opencode.json",
            r#"{"mcp":{"servers":{"cargo-mcp":{"type":"local","command":["/old/cargo-mcp","--root","/existing"],"environment":{"LLVM_COV":"/custom"}}}}}"#,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let config = root.join(file);
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, source).unwrap();
        let install = || {
            Command::new(env!("CARGO_BIN_EXE_cargo-mcp"))
                .args(["agent", "install", client, "--root"])
                .arg(&root)
                .env("CODEX_HOME", &root)
                .env("XDG_CONFIG_HOME", &root)
                .env("CARGO_MCP_SKILLS_DIR", root.join("skills"))
                .env("PATH", &root)
                .output()
                .unwrap()
        };
        let output = install();
        assert!(output.status.success(), "{output:?}");
        let updated = fs::read_to_string(&config).unwrap();
        assert!(updated.contains("/existing") && updated.contains("/custom"));
        assert!(!updated.contains("/old/cargo-mcp"));
        assert!(updated.contains(root.to_str().unwrap()));
        assert!(install().status.success());
        assert_eq!(updated, fs::read_to_string(&config).unwrap());
        for command in ["/other/server", "/old/cargo-mcp.sh", "/old/cargo-mcp.py"] {
            let conflict = source.replace("/old/cargo-mcp", command);
            fs::write(&config, &conflict).unwrap();
            let output = install();
            assert!(!output.status.success());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains("Alias belongs to another command"),
                "{stderr}"
            );
            assert_eq!(conflict, fs::read_to_string(&config).unwrap());
        }
    }
}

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
                .env("CODEX_HOME", root.join("codex-config"))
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
            "mcp\nadd\ncargo-mcp\n--global\n--\n"
        } else {
            "mcp\nadd\ncargo-mcp\n--\n"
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
        .env("CODEX_HOME", root.join("codex-config"))
        .env("PATH", root)
        .env("CARGO_MCP_SKILLS_DIR", &skills)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(fs::read_to_string(&skill).unwrap(), "custom skill");

    let forced = Command::new(env!("CARGO_BIN_EXE_cargo-mcp"))
        .args(["agent", "install", "codex", "--force", "--root"])
        .arg(root)
        .env("CODEX_HOME", root.join("codex-config"))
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
