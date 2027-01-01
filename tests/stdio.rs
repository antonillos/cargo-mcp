use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_cargo-mcp");

fn git(dir: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn project(dir: &Path, name: &str, source: &str) {
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n[features]\nci=[]\n"),
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
}

#[test]
fn prints_version_without_root() {
    let output = Command::new(BIN).arg("--version").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        concat!(
            "cargo-mcp ",
            env!("CARGO_PKG_VERSION"),
            " (",
            env!("CARGO_MCP_BUILD_DATE"),
            ")"
        )
    );
}

#[test]
fn requires_root() {
    assert!(!Command::new(BIN).output().unwrap().status.success());
}

#[test]
fn starts_with_a_stale_root_when_another_one_is_valid() {
    let allowed = tempfile::tempdir().unwrap();
    project(allowed.path(), "stale-root", "");
    let missing = allowed
        .path()
        .canonicalize()
        .unwrap()
        .join("removed-worktree");
    let mut child = Command::new(BIN)
        .arg("--root")
        .arg(&missing)
        .arg("--root")
        .arg(allowed.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut replies = BufReader::new(child.stdout.take().unwrap()).lines();
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}
    }})).unwrap();
    let hello = replies.next().unwrap().unwrap();
    assert!(hello.contains("\"result\""), "{hello}");
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"cargo_workspace","arguments":{"directory":allowed.path()}}
        })
    )
    .unwrap();
    let response = replies.next().unwrap().unwrap();
    assert!(!response.contains("isError\":true"), "{response}");
    assert!(response.contains("\"root\""), "{response}");
    assert!(response.contains("\"name\":\"stale-root\""), "{response}");
    assert!(!response.contains("Ignoring missing"), "{response}");
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Ignoring missing cargo-mcp root"),
        "{stderr}"
    );
    assert!(stderr.contains("removed-worktree"), "{stderr}");
}

#[test]
fn fails_without_any_usable_root() {
    let output = Command::new(BIN)
        .arg("--root")
        .arg("/definitely-missing-cargo-mcp-root")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("No usable cargo-mcp roots"), "{stderr}");
    assert!(String::from_utf8_lossy(&output.stdout).trim().is_empty());
}

#[test]
fn worktrees_over_stdio() {
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().canonicalize().unwrap();
    git(&a, &["init", "-q"]);
    let other = tempfile::tempdir().unwrap();
    let b = other.path().canonicalize().unwrap().join("other");
    git(
        &a,
        &[
            "worktree",
            "add",
            "--orphan",
            "-b",
            "second",
            b.to_str().unwrap(),
        ],
    );
    project(
        &a,
        "alpha",
        r#"const _: () = assert!(env!("RUST_BACKTRACE").as_bytes()[0] == b'0');"#,
    );
    project(&b, "beta", "compile_error!(env!(\"RUST_BACKTRACE\"));");
    let config = other.path().join("opencode");
    fs::create_dir(&config).unwrap();
    let path = config.join("opencode.jsonc");
    let exe = format!("cargo-mcp{}", std::env::consts::EXE_SUFFIX);
    let source = json!({"mcp":{"servers":{"local":{"command":[exe, "--root", a, "--root", a.join("removed")]}}}}).to_string();
    let source = format!(
        "// Keep this comment\n{{{},\n}}\n",
        &source[1..source.len() - 1]
    )
    .replace("\"command\":[", "\"command\":[/* command note */");
    fs::write(config.join("opencode.json"), "{}").unwrap();
    fs::write(&path, &source).unwrap();
    let output = Command::new(BIN)
        .env("XDG_CONFIG_HOME", other.path())
        .args(["agent", "plan", "opencode", "--name", "local", "--root"])
        .arg(&b)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let preview: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(preview["status"], "review_required");
    assert_eq!(preview["issues"][0]["reason"], "missing");
    assert_eq!(preview["diff"], format!("+ \"--root\", {}", json!(b)));
    let mut child = Command::new(BIN)
        .env("XDG_CONFIG_HOME", other.path())
        .arg("--root")
        .arg(&a)
        .arg("--root")
        .arg(&b)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut receive = || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap();
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}
    }})).unwrap();
    assert!(receive()["result"]["capabilities"]["tools"].is_object());
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
    )
    .unwrap();
    let list = receive();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 30);
    let clean = tools.iter().find(|t| t["name"] == "cargo_clean").unwrap();
    let fields = clean["inputSchema"]["properties"].as_object().unwrap();
    assert!(fields.contains_key("directory"));
    assert!(!fields.contains_key("features"));
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object");
    }
    let mut call = |id: usize, name: &str, args: Value| {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":name,"arguments":args}})
        )
        .unwrap();
    };
    call(
        100,
        "cargo_agent_plan",
        json!({"directory":b,"name":"local"}),
    );
    assert_eq!(receive()["result"]["structuredContent"], preview);
    call(
        101,
        "cargo_agent_plan",
        json!({"directory":a.join("src"),"name":"local"}),
    );
    let covered = &receive()["result"]["structuredContent"];
    assert_eq!(covered["covered"], true);
    assert_eq!(covered["diff"], "");
    let args = json!({"directory":b,"name":"local","plan_id":preview["plan_id"]});
    call(102, "cargo_agent_apply", args);
    let change = receive()["result"]["structuredContent"].clone();
    assert_eq!(change["status"], "manual_update_required");
    assert_eq!(
        change["command"],
        json!([exe, "--root", a, "--root", a.join("removed"), "--root", b])
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    let apply = |remove: &Path| {
        Command::new(BIN)
            .env("XDG_CONFIG_HOME", other.path())
            .args(["agent", "apply", "opencode", "--name", "local", "--root"])
            .arg(&b)
            .arg("--plan-id")
            .arg(preview["plan_id"].as_str().unwrap())
            .arg("--remove-missing")
            .arg(remove)
            .output()
            .unwrap()
    };
    let removed = a.join("removed");
    assert!(!apply(&a).status.success());
    fs::create_dir(&removed).unwrap();
    assert!(!apply(&removed).status.success());
    fs::remove_dir(&removed).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    let changed = format!("{source}\n");
    fs::write(&path, &changed).unwrap();
    assert!(!apply(&removed).status.success());
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
    fs::write(&path, &source).unwrap();
    let applied = apply(&removed);
    assert!(applied.status.success(), "{applied:?}");
    let change: Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(change["status"], "manual_update_required");
    assert_eq!(change["path"], json!(path.canonicalize().unwrap()));
    assert_eq!(change["name"], "local");
    assert_eq!(change["command"], json!([exe, "--root", a, "--root", b]));
    assert_eq!(change["removed"], json!([removed]));
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    assert_eq!(
        fs::read_to_string(config.join("opencode.json")).unwrap(),
        "{}"
    );
    assert!(!config.join(".cargo-mcp.lock").exists());
    assert!(apply(&removed).status.success());

    let json_path = config.join("opencode.json");
    let duplicate = json!({"mcp":{"servers":{"local":{"command":[exe, "--root", a]}}}});
    fs::write(&json_path, duplicate.to_string()).unwrap();
    let conflict = apply(&removed);
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("both JSON and JSONC"));
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    assert_eq!(
        fs::read_to_string(&json_path).unwrap(),
        duplicate.to_string()
    );

    fs::remove_file(&path).unwrap();
    let flat = json!({"mcp":{"local":{"command":[exe, "--root", a]}}});
    fs::write(&json_path, flat.to_string()).unwrap();
    let unsupported = apply(&removed);
    assert!(!unsupported.status.success());
    assert!(String::from_utf8_lossy(&unsupported.stderr).contains("mcp.servers"));
    assert_eq!(fs::read_to_string(&json_path).unwrap(), flat.to_string());
    call(
        2,
        "cargo_check",
        json!({"directory":a,"features":["ci"],"offline":true,"env":{"RUST_BACKTRACE":"0"}}),
    );
    call(
        3,
        "cargo_check",
        json!({"directory":b,"all_targets":true,"offline":true,"env":{"RUST_BACKTRACE":"1"}}),
    );
    let mut responses = [receive(), receive()];
    responses.sort_by_key(|r| r["id"].as_u64().unwrap());
    let [good, bad] = responses
        .each_ref()
        .map(|r| &r["result"]["structuredContent"]);
    assert_eq!(good["status"], "succeeded", "{responses:?}");
    assert_eq!(bad["status"], "failed", "{responses:?}");
    assert_ne!(good["execution_id"], bad["execution_id"]);
    assert_eq!(bad["diagnostics"][0]["message"], "1");
    assert_eq!(bad["logs_available"], true);
    call(
        10,
        "cargo_logs",
        json!({
            "execution_id":bad["execution_id"], "stream":"stdout"
        }),
    );
    assert!(
        receive()["result"]["structuredContent"]["text"]
            .as_str()
            .unwrap()
            .contains("compiler-message")
    );
    call(
        11,
        "cargo_logs",
        json!({"execution_id":"../stdout","stream":"stdout"}),
    );
    assert!(receive()["error"].is_object());
    call(
        12,
        "cargo_check",
        json!({"directory":a,"background":true,"offline":true,"env":{"RUST_BACKTRACE":"0"}}),
    );
    let ticket = receive()["result"]["structuredContent"].clone();
    assert_eq!(ticket["status"], "queued");
    call(
        13,
        "cargo_status",
        json!({
            "execution_id": ticket["execution_id"],
            "wait_seconds": 30
        }),
    );
    let status = receive()["result"]["structuredContent"].clone();
    assert_eq!(status["status"], "succeeded", "{status}");
    assert_eq!(status["exit_code"], 0);
    call(
        14,
        "cargo_cancel",
        json!({"execution_id":ticket["execution_id"]}),
    );
    assert_eq!(
        receive()["result"]["structuredContent"]["status"],
        "succeeded"
    );
    call(15, "cargo_jobs", json!({}));
    assert_eq!(
        receive()["result"]["structuredContent"]["jobs"][0]["execution_id"],
        ticket["execution_id"]
    );
    fs::write(
        a.join("src/main.rs"),
        "fn main(){println!(\"{}\",std::env::args().nth(1).unwrap());}",
    )
    .unwrap();
    let options = json!({"directory":a,"env":{"RUST_BACKTRACE":"0"}});
    for (id, name, expected) in [
        (20, "cargo_fmt_check", "failed"),
        (21, "cargo_fmt", "succeeded"),
        (22, "cargo_fmt_check", "succeeded"),
        (23, "cargo_build", "succeeded"),
        (24, "cargo_clippy", "succeeded"),
    ] {
        call(id, name, options.clone());
        let response = receive();
        assert_eq!(
            response["result"]["structuredContent"]["status"], expected,
            "{response}"
        );
    }
    let fmt_options = json!({"directory":a,"packages":["alpha"],"env":{"RUST_BACKTRACE":"0"}});
    let main_file = a.join("src/main.rs");
    let formatted = fs::read(&main_file).unwrap();
    fs::write(&main_file, "fn main(){}\n").unwrap();
    call(35, "cargo_fmt_check", fmt_options.clone());
    let direct = receive();
    let direct = &direct["result"]["structuredContent"];
    assert_eq!(direct["status"], "failed", "{direct}");
    assert_eq!(
        direct["format_context"]["manifest_path"],
        json!(a.join("Cargo.toml"))
    );
    assert_eq!(direct["format_context"]["scope"], "packages");
    assert_eq!(direct["format_context"]["packages"], json!(["alpha"]));
    assert!(direct["format_context"]["requested_toolchain"].is_null());
    call(36, "cargo_verify", fmt_options);
    let verify = receive();
    let fmt = &verify["result"]["structuredContent"]["stages"][0];
    assert_eq!(fmt["status"], direct["status"], "{verify}");
    assert_eq!(fmt["format_context"], direct["format_context"]);
    fs::write(&main_file, "use example::{item10, item2};\nfn main(){}\n").unwrap();
    let style_options = json!({"directory":a,"style_edition":"2024"});
    call(37, "cargo_fmt_check", style_options.clone());
    assert_eq!(receive()["result"]["structuredContent"]["status"], "failed");
    assert!(
        fs::read_to_string(&main_file)
            .unwrap()
            .contains("item10, item2")
    );
    call(38, "cargo_fmt", style_options.clone());
    assert_eq!(
        receive()["result"]["structuredContent"]["status"],
        "succeeded"
    );
    assert!(
        fs::read_to_string(&main_file)
            .unwrap()
            .contains("item2, item10")
    );
    call(39, "cargo_fmt_check", style_options);
    assert_eq!(
        receive()["result"]["structuredContent"]["status"],
        "succeeded"
    );
    fs::write(main_file, formatted).unwrap();

    let mut run = options.clone();
    run["program_args"] = json!(["--example argument"]);
    call(25, "cargo_run", run);
    let response = receive();
    let result = &response["result"]["structuredContent"];
    assert_eq!(result["status"], "succeeded", "{response}");
    assert!(!result.to_string().contains("--example argument"));
    call(
        26,
        "cargo_logs",
        json!({"execution_id":result["execution_id"],"stream":"stdout"}),
    );
    assert!(
        receive()["result"]["structuredContent"]["text"]
            .as_str()
            .unwrap()
            .contains("--example argument")
    );
    fs::create_dir(a.join("tests")).unwrap();
    fs::write(a.join("tests/smoke.rs"), "#[test]\nfn smoke() {}\n").unwrap();
    call(
        28,
        "cargo_test",
        json!({"directory":a,"test_filter":"smoke","env":{"RUST_BACKTRACE":"0"}}),
    );
    assert_eq!(
        receive()["result"]["structuredContent"]["tests"]["passed"],
        1
    );
    call(29, "cargo_bench", options.clone());
    let response = receive();
    assert_eq!(
        response["result"]["structuredContent"]["status"], "succeeded",
        "{response}"
    );
    let mut verify = options.clone();
    verify["locked"] = json!(true);
    verify["deny_warnings"] = json!(true);
    call(30, "cargo_verify", verify.clone());
    let response = receive();
    let result = &response["result"]["structuredContent"];
    assert_eq!(result["status"], "succeeded", "{response}");
    assert_eq!(result["stages"][2]["tests"]["passed"], 1);
    call(
        31,
        "cargo_logs",
        json!({"execution_id":result["execution_id"],"stage":"test","stream":"stdout"}),
    );
    assert!(
        receive()["result"]["structuredContent"]["text"]
            .as_str()
            .unwrap()
            .contains("compiler-artifact")
    );
    fs::write(a.join("tests/smoke.rs"), "#[test] fn smoke(){}\n").unwrap();
    call(32, "cargo_verify", verify);
    let response = receive();
    let result = &response["result"]["structuredContent"];
    assert_eq!(result["status"], "failed", "{response}");
    assert_eq!(result["stages"][1]["status"], "skipped");
    call(27, "cargo_clean", options);
    let response = receive();
    assert_eq!(
        response["result"]["structuredContent"]["status"], "succeeded",
        "{response}"
    );
    call(4, "cargo_workspace", json!({"directory":a}));
    assert_eq!(
        receive()["result"]["structuredContent"]["members"][0]["name"],
        "alpha"
    );
    call(5, "cargo_metadata", json!({"directory":b}));
    assert_eq!(
        receive()["result"]["structuredContent"]["packages"][0]["name"],
        "beta"
    );
    call(6, "cargo_toolchain", json!({"directory":a}));
    assert!(receive()["result"]["structuredContent"]["rustc"].is_string());
    call(7, "cargo_capabilities", json!({}));
    let capabilities = receive();
    let result = &capabilities["result"]["structuredContent"];
    assert!(result["optional_on_path"].is_object());
    let identity = &result["runtimeIdentity"];
    assert_eq!(identity["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        identity["revision"].as_str(),
        option_env!("CARGO_MCP_REVISION")
    );
    assert_eq!(
        identity["skillsFingerprint"],
        env!("CARGO_MCP_SKILLS_FINGERPRINT")
    );
    assert_eq!(identity["skillsFingerprint"].as_str().unwrap().len(), 64);
    assert_eq!(identity["capabilitiesVersion"], 1);
    let outside = other.path().canonicalize().unwrap();
    project(&outside, "outside", "");
    call(8, "cargo_jobs", json!({}));
    let jobs_before = receive()["result"]["structuredContent"]["jobs"].clone();
    assert!(jobs_before.is_array());
    for (name, args, rejected_path) in [
        (
            "cargo_workspace",
            json!({"directory":outside}),
            outside.clone(),
        ),
        ("cargo_fmt", json!({"directory":outside}), outside.clone()),
        ("cargo_test", json!({"directory":outside}), outside.clone()),
        (
            "cargo_clippy",
            json!({"directory":outside,"background":true}),
            outside.clone(),
        ),
        (
            "cargo_update",
            json!({"directory":outside,"dependencies":["beta"]}),
            outside.clone(),
        ),
        (
            "cargo_tree",
            json!({"directory":outside,"background":true}),
            outside.clone(),
        ),
        ("cargo_audit", json!({"directory":outside}), outside.clone()),
        (
            "cargo_deny",
            json!({"directory":outside,"background":true}),
            outside.clone(),
        ),
        (
            "cargo_update",
            json!({"directory":a,"manifest_path":outside.join("Cargo.toml")}),
            outside.join("Cargo.toml"),
        ),
        (
            "cargo_add",
            json!({"directory":a,"path":outside,"background":true}),
            outside.clone(),
        ),
    ] {
        call(8, name, args.clone());
        let response = receive();
        if args["directory"] == json!(outside) {
            let result = &response["result"]["structuredContent"];
            assert_eq!(
                result["status"], "authorization_required",
                "{name}: {response}"
            );
            assert_eq!(result["directory"], json!(outside));
            assert_eq!(result["operation"], name);
            assert_eq!(result["interactive_setup"]["required"], true);
            assert_eq!(
                result["interactive_setup"]["questions"][0]["options"]
                    .as_array()
                    .unwrap()
                    .len(),
                3
            );
            assert!(result.get("execution_id").is_none());
            continue;
        }
        assert_eq!(response["error"]["code"], -32602, "{name}: {response}");
        let message = response["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("Path outside authorized roots"),
            "{message}"
        );
        assert!(
            message.contains(rejected_path.to_str().unwrap()),
            "{message}"
        );
        assert!(message.contains("confirm with the user"), "{message}");
        assert!(message.contains("--root"), "{message}");
        assert!(message.contains("cargo_workspace"), "{message}");
        assert!(response.get("result").is_none(), "{name}: {response}");
    }
    call(8, "cargo_jobs", json!({}));
    assert_eq!(
        receive()["result"]["structuredContent"]["jobs"],
        jobs_before
    );
    call(
        50,
        "cargo_add",
        json!({"directory":a,"path":b,"offline":true}),
    );
    let added = receive();
    assert_eq!(
        added["result"]["structuredContent"]["status"], "succeeded",
        "{added}"
    );
    call(
        51,
        "cargo_tree",
        json!({"directory":a,"depth":1,"offline":true}),
    );
    let tree = receive();
    assert!(
        tree["result"]["structuredContent"]["lines"]
            .to_string()
            .contains("beta"),
        "{tree}"
    );
    call(
        52,
        "cargo_update",
        json!({"directory":a,"dependencies":["beta"],"offline":true,"dry_run":true}),
    );
    let updated = receive();
    assert_eq!(
        updated["result"]["structuredContent"]["status"], "succeeded",
        "{updated}"
    );
    call(
        53,
        "cargo_remove",
        json!({"directory":a,"dependencies":["beta"],"offline":true}),
    );
    let removed = receive();
    assert_eq!(
        removed["result"]["structuredContent"]["status"], "succeeded",
        "{removed}"
    );
    assert!(
        !fs::read_to_string(a.join("Cargo.toml"))
            .unwrap()
            .contains("beta")
    );
    fs::write(b.join("Cargo.toml"), "[broken").unwrap();
    call(9, "cargo_metadata", json!({"directory":b}));
    assert!(receive()["error"].is_object());
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn confirms_only_one_checkout_call() {
    let allowed = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    project(outside.path(), "outside", "");
    let directory = outside.path().canonicalize().unwrap();
    let config = allowed.path().join("opencode");
    fs::create_dir(&config).unwrap();
    let path = config.join("opencode.json");
    let exe = format!("cargo-mcp{}", std::env::consts::EXE_SUFFIX);
    let original = json!({"mcp":{"servers":{"cargo-mcp":{"type":"local","command":[exe, "--root", allowed.path(), "--root", config.join("missing")], "disabled":false}}}}).to_string();
    fs::write(&path, &original).unwrap();
    let mut child = Command::new(BIN)
        .env("XDG_CONFIG_HOME", allowed.path())
        .arg("--root")
        .arg(allowed.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut receive = || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap();
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","capabilities":{"elicitation":{"form":{}}},"clientInfo":{"name":"test","version":"1"}
    }})).unwrap();
    let init = receive();
    let icon = &init["result"]["serverInfo"]["icons"][0];
    assert_eq!(icon["mimeType"], "image/svg+xml");
    let src = icon["src"].as_str().unwrap();
    let data = src.strip_prefix("data:image/svg+xml;base64,").unwrap();
    use base64::prelude::*;
    assert_eq!(
        BASE64_STANDARD.decode(data).unwrap(),
        include_bytes!("../mcp-icon.svg")
    );
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":10,"method":"tools/call","params":{
            "name":"cargo_agent_plan","arguments":{"directory":directory}
        }})
    )
    .unwrap();
    let plan = receive();
    let args =
        json!({"directory":directory,"plan_id":plan["result"]["structuredContent"]["plan_id"]});
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","id":11,"method":"tools/call","params":{
            "name":"cargo_agent_apply","arguments":args
        }})
    )
    .unwrap();
    let response = receive();
    let change = &response["result"]["structuredContent"];
    assert_eq!(change["status"], "manual_update_required", "{response}");
    assert_eq!(
        change["command"],
        json!([
            exe,
            "--root",
            allowed.path(),
            "--root",
            config.join("missing"),
            "--root",
            directory
        ])
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert!(!config.join(".cargo-mcp.lock").exists());
    for (id, action, allow) in [
        (1, "accept", true),
        (2, "accept", false),
        (3, "decline", false),
        (4, "cancel", false),
    ] {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
                "name":"cargo_workspace","arguments":{"directory":directory}
            }})
        )
        .unwrap();
        let prompt = receive();
        assert_eq!(prompt["method"], "elicitation/create", "{prompt}");
        assert!(
            prompt["params"]["message"]
                .as_str()
                .unwrap()
                .contains("cargo_workspace")
        );
        let mut answer = json!({"action":action});
        if action == "accept" {
            answer["content"] = json!({"allow":allow});
        }
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":prompt["id"],"result":answer})
        )
        .unwrap();
        let response = receive();
        if allow {
            assert_eq!(
                response["result"]["structuredContent"]["root"],
                json!(directory),
                "{response}"
            );
        } else {
            assert_eq!(response["error"]["code"], -32602, "{response}");
            let reason = match action {
                "cancel" => "Client cancelled",
                "decline" => "Client declined",
                _ => "no explicit checkout approval",
            };
            assert!(
                response["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains(reason)
            );
        }
    }
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn optional_tools_validate_directory_before_reporting_availability() {
    let allowed = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    project(allowed.path(), "allowed", "");
    project(outside.path(), "outside", "");
    let mut child = Command::new(BIN)
        .arg("--root")
        .arg(allowed.path())
        .env("PATH", allowed.path())
        .env("CARGO_HOME", allowed.path().join("empty-cargo-home"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut replies = BufReader::new(child.stdout.take().unwrap()).lines();
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}
    }})).unwrap();
    assert!(replies.next().unwrap().unwrap().contains("\"result\""));
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    for (name, binary) in [
        ("cargo_nextest", "cargo-nextest"),
        ("cargo_coverage", "cargo-llvm-cov"),
        ("cargo_crap", "cargo-llvm-cov"),
        ("cargo_outdated", "cargo-outdated"),
        ("cargo_audit", "cargo-audit"),
        ("cargo_deny", "cargo-deny"),
    ] {
        for (root, expected) in [
            (outside.path(), "outside authorized roots".to_owned()),
            (allowed.path(), format!("cargo install {binary} --locked")),
        ] {
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                    "params":{"name":name,"arguments":{"directory":root}}
                })
            )
            .unwrap();
            let response = replies.next().unwrap().unwrap();
            assert!(
                response.to_lowercase().contains(&expected),
                "{name}: {response}"
            );
        }
    }
    drop(input);
    assert!(child.wait().unwrap().success());
}
