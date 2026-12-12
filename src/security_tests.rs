use super::*;
use crate::project::on_path;
use std::fs;

#[test]
fn distinguishes_findings_from_incomplete_reports() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stdout");
    fs::write(&path, "{}").unwrap();
    assert_eq!(verdict(audit(&path), Some(1))["verdict"], "execution_error");
    let item = json!({"advisory":{"id":"RUSTSEC-test","title":"example"},"package":{"name":"example","version":"1"}});
    fs::write(
        &path,
        json!({"vulnerabilities":{"count":6,"list":vec![item;6]},"warnings":{"unmaintained":[{}]}})
            .to_string(),
    )
    .unwrap();
    let result = verdict(audit(&path), Some(1));
    assert_eq!(result["verdict"], "findings");
    assert_eq!(result["findings"].as_array().unwrap().len(), 5);
    assert_eq!(result["warnings"], 1);
    assert_eq!(result["truncated"], true);
    fs::write(
        &path,
        json!({"vulnerabilities":{"count":0,"list":[]},"warnings":{}}).to_string(),
    )
    .unwrap();
    assert_eq!(verdict(audit(&path), Some(0))["verdict"], "clean");
    assert_eq!(verdict(audit(&path), Some(1))["verdict"], "execution_error");
}

#[test]
fn requires_deny_summary_and_combines_checks() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("stdout");
    let err = dir.path().join("stderr");
    fs::write(&out, "").unwrap();
    fs::write(&err, "invalid\n").unwrap();
    assert!(deny(&err, &out).is_err());
    let event = json!({"type":"diagnostic","fields":{"code":"duplicate","severity":"warning","message":"duplicate crate"}});
    let summary = json!({"type":"summary","fields":{"bans":{"errors":0,"warnings":1},"licenses":{"errors":0,"warnings":0}}});
    fs::write(&err, format!("{event}\n{summary}\n")).unwrap();
    let result = verdict(deny(&err, &out), Some(0));
    assert_eq!(result["verdict"], "warnings");
    assert_eq!(result["findings"][0]["code"], "duplicate");
    assert!(deny_counts(json!({"bans":{}}), vec![]).is_err());
}

#[tokio::test]
async fn runs_security_jobs_with_optional_tools_when_available() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    fs::create_dir(path.join("src")).unwrap();
    fs::write(path.join("src/lib.rs"), "").unwrap();
    fs::write(
        path.join("Cargo.toml"),
        "[package]\nname='sample'\nversion='0.1.0'\nedition='2024'",
    )
    .unwrap();
    fs::write(
        path.join("Cargo.lock"),
        "version = 4\n[[package]]\nname = \"sample\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let roots = Roots::new(vec![path.clone()]).unwrap();
    for (tool, checks, binary) in [
        (Tool::Audit, json!([]), "cargo-audit"),
        (Tool::Deny, json!(["bans"]), "cargo-deny"),
    ] {
        let request: Request =
            serde_json::from_value(json!({"directory":path,"no_fetch":true,"checks":checks}))
                .unwrap();
        let result = request.execute(roots.clone(), tool, path.clone()).await;
        if on_path(binary) {
            let result = result.unwrap();
            assert!(result["verdict"].is_string());
            if tool == Tool::Deny {
                assert_eq!(result["verdict"], "clean", "{result}");
            }
        } else {
            assert!(result.unwrap_err().contains(binary));
        }
    }
}

#[test]
fn builds_audit_and_deny_commands_without_plugins() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    fs::write(path.join("Cargo.lock"), "").unwrap();
    let roots = Roots::new(vec![path.clone()]).unwrap();
    let request: Request = serde_json::from_value(json!({
        "directory": path, "no_fetch": true, "checks": ["licenses"]
    }))
    .unwrap();
    let manifest = path.join("Cargo.toml");
    let deny = request
        .command(&roots, Tool::Deny, &path, &manifest)
        .unwrap();
    let args: Vec<_> = deny.as_std().get_args().collect();
    assert!(args.contains(&std::ffi::OsStr::new("--disable-fetch")));
    assert!(args.contains(&std::ffi::OsStr::new("licenses")));
    assert!(
        request
            .command(&roots, Tool::Audit, &path, &manifest)
            .is_err()
    );
    let audit: Request = serde_json::from_value(json!({"directory":path,"no_fetch":true})).unwrap();
    let command = audit
        .command(&roots, Tool::Audit, &path, &manifest)
        .unwrap();
    assert!(command.as_std().get_args().any(|arg| arg == "--no-fetch"));
}

#[cfg(unix)]
#[tokio::test]
async fn launch_parses_both_streams_without_installed_plugins() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = Command::new("printf");
    command.arg(r#"{"vulnerabilities":{"count":0,"list":[]},"warnings":{}}"#);
    let result = launch(command, Tool::Audit, dir.path().to_owned())
        .await
        .unwrap();
    assert_eq!(result["verdict"], "clean");
    let mut command = Command::new("printf");
    command.arg(r#"{"type":"summary","fields":{"licenses":{"errors":1,"warnings":0}}}"#);
    let result = launch(command, Tool::Deny, dir.path().to_owned())
        .await
        .unwrap();
    assert_eq!(result["verdict"], "findings");
}

#[test]
fn maps_deny_checks_and_rejects_them_for_audit() {
    let request: Request = serde_json::from_value(
        json!({"directory":"/repo","checks":["licenses","bans","advisories","sources"]}),
    )
    .unwrap();
    assert_eq!(
        request.checks.iter().map(Policy::name).collect::<Vec<_>>(),
        ["licenses", "bans", "advisories", "sources"]
    );
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots::new(vec![dir.path().into()]).unwrap();
    assert!(
        request
            .configure_audit(&mut Command::new("cargo"), &roots, dir.path())
            .is_err()
    );
}
