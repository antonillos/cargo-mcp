use std::{
    fs,
    path::Path,
    process::{Command, Output},
    sync::Barrier,
};

fn install(root: &Path, client: &str, name: &str, options: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cargo-mcp"))
        .args(["agent", "install", client, "--name", name, "--root"])
        .arg(root)
        .args(options)
        .env("CODEX_HOME", root)
        .env("XDG_CONFIG_HOME", root)
        .env("CARGO_MCP_SKILLS_DIR", root.join("skills"))
        .env("PATH", root)
        .output()
        .unwrap()
}

const CLIENTS: [(&str, &str); 2] = [
    ("codex", "config.toml"),
    ("opencode", "opencode/opencode.json"),
];

#[test]
fn concurrent_installs_publish_exactly_one_complete_config() {
    for (client, file) in CLIENTS {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let gate = Barrier::new(2);
        let results = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                gate.wait();
                install(root, client, "first", &[])
            });
            gate.wait();
            let second = install(root, client, "second", &[]);
            [first.join().unwrap(), second]
        });
        let config = fs::read(root.join(file)).unwrap();
        for (alias, output) in ["first", "second"].into_iter().zip(&results) {
            let fragment = install(root, client, alias, &["--print"]);
            assert!(fragment.status.success(), "{fragment:?}");
            assert_eq!(output.status.success(), config == fragment.stdout);
            if !output.status.success() {
                assert!(String::from_utf8_lossy(&output.stderr).contains("--print"));
            }
        }
        assert_eq!(
            results
                .iter()
                .filter(|output| output.status.success())
                .count(),
            1
        );
    }
}

#[test]
fn first_registration_preserves_a_custom_skill_unless_forced() {
    for options in [&[][..], &["--force"][..]] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let skill = root.join("skills/cargo-mcp/SKILL.md");
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        fs::write(&skill, "custom skill").unwrap();

        let output = install(root, "codex", "cargo-mcp", options);
        assert!(root.join("config.toml").is_file());
        assert_eq!(output.status.success(), !options.is_empty(), "{output:?}");
        if options.is_empty() {
            assert_eq!(fs::read_to_string(&skill).unwrap(), "custom skill");
        } else {
            assert_eq!(
                fs::read_to_string(&skill).unwrap(),
                include_str!("../skills/cargo-mcp/SKILL.md")
            );
            let backup = fs::read_dir(skill.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("SKILL.md.bak.")
                })
                .unwrap();
            assert_eq!(fs::read_to_string(backup).unwrap(), "custom skill");
        }
    }
}

#[test]
fn print_preserves_existing_configs_and_creates_no_skill() {
    for (client, file, original) in [
        ("codex", "config.toml", "model = \"custom\"\n"),
        (
            "opencode",
            "opencode/opencode.json",
            "{\"model\":\"custom\"}",
        ),
        ("opencode", "opencode/opencode.jsonc", "{ /* custom */ }"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let config = root.join(file);
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, original).unwrap();

        let rejected = install(root, client, "custom.alias", &[]);
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("--print"));
        let printed = install(root, client, "custom.alias", &["--print"]);
        assert!(printed.status.success(), "{printed:?}");
        let fragment = String::from_utf8(printed.stdout).unwrap();
        if client == "codex" {
            let doc = fragment.parse::<toml_edit::DocumentMut>().unwrap();
            assert_eq!(
                doc["mcp_servers"]["custom.alias"]["args"]
                    .as_array()
                    .unwrap()
                    .get(0)
                    .unwrap()
                    .as_str(),
                Some("--root")
            );
        } else {
            let doc: serde_json::Value = serde_json::from_str(&fragment).unwrap();
            assert_eq!(
                doc["mcp"]["servers"]["custom.alias"]["command"][1],
                "--root"
            );
        }
        assert_eq!(fs::read_to_string(config).unwrap(), original);
        assert!(!root.join("skills").exists());
    }
}
