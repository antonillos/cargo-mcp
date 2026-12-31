use super::*;
use std::fs;

fn absolute_test_root() -> &'static Path {
    if cfg!(windows) {
        Path::new(r"C:\cargo-path-test")
    } else {
        Path::new("/cargo-path-test")
    }
}

#[test]
fn effective_path_appends_cargo_home_after_existing_entries() {
    let root = absolute_test_root();
    let system_bin = root.join("system").join("bin");
    let cargo_home = root.join("cargo");
    let home = root.join("home");
    let cargo_bin = cargo_home.join("bin");
    let inherited = std::env::join_paths([&system_bin]).unwrap();
    let augmented = effective_path(
        Some(&inherited),
        Some(cargo_home.as_os_str()),
        Some(home.as_os_str()),
    )
    .unwrap();

    assert_eq!(
        std::env::split_paths(&augmented).collect::<Vec<_>>(),
        [system_bin, cargo_bin],
    );
    assert_eq!(
        effective_path(Some(&augmented), Some(cargo_home.as_os_str()), None),
        Some(augmented),
    );
}

#[test]
fn effective_path_uses_home_when_cargo_home_is_unusable() {
    let home = absolute_test_root();
    let cargo_bin = home.join(".cargo").join("bin");
    for inherited in [None, Some(OsStr::new(""))] {
        let path = effective_path(
            inherited,
            Some(OsStr::new("relative-cargo")),
            Some(home.as_os_str()),
        )
        .unwrap();

        let mut dirs = std::env::split_paths(&path);
        assert_eq!(dirs.next().as_deref(), Some(cargo_bin.as_path()));
        assert_eq!(dirs.next(), None);
    }
}

#[test]
fn effective_path_ignores_relative_homes() {
    assert_eq!(
        effective_path(
            None,
            Some(OsStr::new("relative-cargo")),
            Some(OsStr::new("relative-home")),
        ),
        None,
    );
}

#[test]
fn local_path_coverage_selects_only_nonmember_path_packages() {
    let metadata = json!({
        "workspace_members": ["app"],
        "packages": [
            {"id": "app", "name": "app", "source": null},
            {"id": "registry", "name": "registry", "source": "registry+https://example.com"},
            {"id": "patch", "name": "patched-pkg", "source": null},
            {"id": "another-patch", "name": "patched-pkg", "source": null},
            {"id": "other", "name": "other", "source": null}
        ]
    });
    let selected: Vec<_> = local_path_packages(&metadata)
        .map(|package| &package["id"])
        .collect();
    assert_eq!(
        selected,
        [&json!("patch"), &json!("another-patch"), &json!("other")]
    );
    let check: Check = serde_json::from_value(
        json!({"directory":".", "locked":true,"target":"example-target","profile":"release"}),
    )
    .unwrap();
    let args = check.args(Operation::Crap).unwrap();
    let (packages, dependencies) =
        dependency_coverage(&check, Path::new("Cargo.toml"), &args, &metadata);
    assert_eq!(packages, ["other", "patched-pkg"]);
    let report = dependencies.unwrap().report;
    assert!(
        report.as_std().get_args().collect::<Vec<_>>().ends_with(
            &[
                "llvm-cov",
                "report",
                "--include-build-script",
                "--manifest-path",
                "Cargo.toml",
                "--locked",
                "--target=example-target",
                "--profile=release",
            ]
            .map(std::ffi::OsStr::new)
        )
    );
    assert!(
        dependency_coverage(&check, Path::new("Cargo.toml"), &args, &json!({}))
            .1
            .is_none()
    );
    assert_eq!(
        crap_coverage_args(&packages, true).collect::<Vec<_>>(),
        ["--include-build-script", "--no-rustc-wrapper"]
    );
    assert_eq!(
        crap_coverage_args(&[], false).collect::<Vec<_>>(),
        ["--include-build-script", "--all-targets"]
    );
    let mut result = json!({});
    Roots::report_local_path_coverage(&mut result, &[]);
    assert_eq!(result, json!({}));
    Roots::report_local_path_coverage(&mut result, &packages);
    assert_eq!(result["local_path_coverage"]["packages"], json!(packages));
}

#[test]
fn verify_reports_llvm_errors_from_the_log_tail() {
    let dir = tempfile::tempdir().unwrap();
    for (message, hint) in [
        ("raw profile version mismatch", "llvm-profdata"),
        ("failed to find llvm-tools-preview", "Ask before installing"),
    ] {
        let log = format!("{}\n{message}", "x".repeat(9000));
        fs::write(dir.path().join("stderr"), log).unwrap();
        let mut result = json!({"status":"failed","stage":"llvm-cov"});
        add_llvm_hint(dir.path(), &mut result);
        let stage = stage_summary("test", &result);
        assert!(stage["error"].as_str().unwrap().contains(hint));
    }
}

#[test]
fn finds_nearest_baseline_within_authorized_repository() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let member = root.join("rust/dispatcher");
    fs::create_dir_all(&member).unwrap();
    fs::create_dir_all(root.join("tools/crap")).unwrap();
    fs::write(root.join(".git"), "gitdir: elsewhere").unwrap();
    let baseline = root.join("tools/crap/baseline.json");
    fs::write(&baseline, "{}").unwrap();
    let roots = Roots::new(vec![root.clone()]).unwrap();
    assert_eq!(roots.crap_baseline(&member).unwrap(), Some(baseline));
    let restricted = Roots::new(vec![member.clone()]).unwrap();
    assert_eq!(restricted.crap_baseline(&member).unwrap(), None);
    fs::write(member.join(".git"), "gitdir: nested").unwrap();
    assert_eq!(roots.crap_baseline(&member).unwrap(), None);
}

#[test]
fn partial_measurements_skip_the_global_budget() {
    let root = Path::new("/repo");
    let baseline = root.join("tools/crap/baseline.json");
    let data = json!({"workspace_root":root,"packages":[
        {"manifest_path":"/repo/a/Cargo.toml"},{"manifest_path":"/repo/b/Cargo.toml"}
    ]});
    let mut check: Check = serde_json::from_value(json!({"directory":root})).unwrap();
    let skip = |c: &Check| Roots::skip_budget(c, root, &baseline, &data);
    assert!(skip(&check).is_some());
    check.workspace = true;
    assert_eq!(skip(&check), None);
    assert!(Roots::skip_budget(&check, &root.join("a"), &baseline, &data).is_some());
    check.exclude.push("b".into());
    assert_eq!(
        skip(&check.stage_options(Operation::Crap)),
        Some("package selection")
    );
    check.exclude.clear();
    check.workspace = false;
    check.packages.push("a".into());
    assert_eq!(skip(&check), Some("package selection"));
    check.packages.clear();
    check.features.push("demo".into());
    assert_eq!(skip(&check), Some("feature or target selection"));
}

#[test]
fn nested_workspace_requires_a_matching_baseline_scope() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("rust/dispatcher");
    let baseline = dir.path().join("tools/crap/baseline.json");
    fs::create_dir_all(baseline.parent().unwrap()).unwrap();
    let check = serde_json::from_value(json!({"directory":workspace})).unwrap();
    let data = json!({"workspace_root":workspace,"packages":[
        {"manifest_path":workspace.join("Cargo.toml")}
    ]});
    for (scope, expected) in [
        (None, false),
        (Some("rust/other"), false),
        (Some("rust/dispatcher"), true),
    ] {
        fs::write(&baseline, json!({"rust_workspace":scope}).to_string()).unwrap();
        assert_eq!(
            Roots::skip_budget(&check, &workspace, &baseline, &data).is_none(),
            expected
        );
    }
}

#[test]
fn budget_scope_reports_baseline_and_skip_reason() {
    let baseline = Path::new("/repo/tools/crap/baseline.json");
    let mut measured = json!({"gate":{"passed":null}});
    Roots::report_budget_scope(&mut measured, Some(baseline), Some("package selection"));
    assert_eq!(measured["baseline_path"], json!(baseline));
    assert_eq!(measured["gate"]["skipped_reason"], "package selection");
    assert!(measured["gate"]["passed"].is_null());

    let mut failed = json!({"status":"failed"});
    Roots::report_budget_scope(&mut failed, Some(baseline), Some("package selection"));
    assert!(failed.get("gate").is_none());

    let mut unbudgeted = json!({"gate":{"passed":null}});
    Roots::report_budget_scope(&mut unbudgeted, None, None);
    assert_eq!(unbudgeted, json!({"gate":{"passed":null}}));
}

#[test]
fn verification_preserves_crap_metadata() {
    let environment = json!({"os":"linux","architecture":"x86_64","requested_toolchain":"stable"});
    let stage = stage_summary(
        "test",
        &json!({
            "status":"succeeded","environment":environment,
            "gate":{"warnings":7,"limit":7,"passed":true},
            "functions":12,"truncated":true,"report_path":"/logs/stdout"
        }),
    );
    assert_eq!(stage["environment"], environment);
    assert_eq!(stage["gate"]["passed"], true);
    assert_eq!(stage["functions"], 12);
    assert_eq!(stage["truncated"], true);
    assert_eq!(stage["report_path"], "/logs/stdout");
}

#[test]
fn ci_flags_and_conflicts() {
    let mut check: Check = serde_json::from_value(json!({
        "directory":"/repo","workspace":true,"exclude":["demo"],
        "all_targets":true,"features":["a","b"],"locked":true,
        "profile":"dev","target":"aarch64-apple-darwin","offline":true
    }))
    .unwrap();
    assert_eq!(
        check.args(Operation::Check).unwrap(),
        [
            "check",
            "--message-format=json",
            "--workspace",
            "--all-targets",
            "--locked",
            "--offline",
            "--exclude=demo",
            "--features=a",
            "--features=b",
            "--target=aarch64-apple-darwin",
            "--profile=dev"
        ]
    );
    check.packages.push("app".into());
    assert!(check.args(Operation::Check).is_err());
    check.workspace = false;
    assert!(check.args(Operation::Check).is_err());
    check.exclude.clear();
    assert!(
        check
            .args(Operation::Check)
            .unwrap()
            .contains(&"--package=app".into())
    );
    check.all_features = true;
    assert!(check.args(Operation::Check).is_err());
}

#[test]
fn rejects_missing_manifest_and_unsafe_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots::new(vec![dir.path().into()]).unwrap();
    let mut p: Project = serde_json::from_value(json!({"directory":dir.path()})).unwrap();
    roots.prepare(&mut p).unwrap();
    assert!(roots.manifest(&p).is_err());
    p.env.insert("RUSTC".into(), "other".into());
    assert!(roots.prepare(&mut p).is_err());
    assert!(roots.resolve(&dir.path().join("..")).is_err());
}

#[test]
fn ignores_missing_roots_and_keeps_the_valid_ones() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let ignored = outside.path().join("late");
    fs::write(dir.path().join("file"), "").unwrap();
    let roots = Roots::new(vec![ignored.clone(), dir.path().to_path_buf()]).unwrap();
    assert!(roots.resolve(&dir.path().join("file")).is_ok());
    assert!(roots.resolve(outside.path()).is_err());
    fs::create_dir(&ignored).unwrap();
    assert!(roots.resolve(&ignored).is_err());
}

#[test]
fn fails_when_no_configured_root_remains_usable() {
    let error = Roots::new(vec![PathBuf::from("/definitely-missing-root")])
        .err()
        .unwrap();
    assert!(error.contains("No usable cargo-mcp roots"));
    let dir = tempfile::tempdir().unwrap();
    assert!(Roots::new(vec![dir.path().join("gone")]).is_err());
}

#[cfg(unix)]
#[test]
fn fails_on_inaccessible_root_instead_of_ignoring_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let valid = dir.path().join("valid");
    fs::create_dir(&valid).unwrap();
    let gate = dir.path().join("gate");
    fs::create_dir(&gate).unwrap();
    let sealed = gate.join("sealed");
    fs::create_dir(&sealed).unwrap();
    let restore = fs::metadata(&gate).unwrap().permissions();
    let mut denied = restore.clone();
    denied.set_mode(0o000);
    fs::set_permissions(&gate, denied).unwrap();
    let outcome = Roots::new(vec![sealed, dir.path().to_path_buf()]);
    fs::set_permissions(&gate, restore).unwrap();
    let error = match outcome {
        Err(error) => error,
        Ok(_) if nix::unistd::Uid::effective().is_root() => return,
        Ok(_) => panic!("chmod 000 should deny directory access for unprivileged users"),
    };
    assert!(error.contains("Permission denied"), "{error}");
}

#[cfg(unix)]
#[test]
fn rejects_symlink_escape() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let link = dir.path().join("Cargo.toml");
    let target = outside.path().join("Cargo.toml");
    fs::write(&target, "").unwrap();
    std::os::unix::fs::symlink(target, &link).unwrap();
    let roots = Roots::new(vec![dir.path().into()]).unwrap();
    assert!(roots.resolve(&link).is_err());
}

#[tokio::test]
async fn discovers_virtual_workspace_from_member() {
    let dir = tempfile::tempdir().unwrap();
    let member = dir.path().join("app");
    fs::create_dir_all(member.join("src")).unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nmembers=['app']\nresolver='3'",
    )
    .unwrap();
    fs::write(
        member.join("Cargo.toml"),
        "[package]\nname='app'\nversion='0.1.0'\nedition='2024'",
    )
    .unwrap();
    fs::write(member.join("src/lib.rs"), "").unwrap();
    let roots = Roots::new(vec![dir.path().into()]).unwrap();
    let project = || serde_json::from_value(json!({"directory":member})).unwrap();
    let data = roots.metadata(project(), true).await.unwrap();
    assert_eq!(data["root"], json!(dir.path().canonicalize().unwrap()));
    assert_eq!(data["members"][0]["name"], "app");
    let narrow = Roots::new(vec![member.clone()]).unwrap();
    assert!(narrow.metadata(project(), true).await.is_err());
}

#[test]
fn runner_options_are_scoped_to_their_operations() {
    let mut check: Check =
        serde_json::from_value(json!({"directory":"/repo","test_filter":"smoke"})).unwrap();
    assert!(check.args(Operation::Test).is_ok());
    assert!(check.args(Operation::Build).is_err());
    check.crap = true;
    assert!(check.args(Operation::Verify).is_err());
    check.crap = false;
    check.test_filter = None;
    check.bin = Some("app".into());
    assert!(check.args(Operation::Run).is_ok());
    assert!(check.args(Operation::Clippy).is_err());
    check.example = Some("demo".into());
    assert!(check.args(Operation::Run).is_err());
    check.bin = None;
    check.example = None;
    check.profile = Some("dev".into());
    assert!(
        check
            .args(Operation::Nextest)
            .unwrap()
            .contains(&"--cargo-profile=dev".into())
    );
    assert!(
        check
            .args(Operation::Coverage)
            .unwrap()
            .contains(&"--summary-only".into())
    );
    assert!(check.args(Operation::Fmt).is_err());
    check.project.toolchain = Some("-invalid".into());
    assert!(check.project.validate_environment().is_err());
    check.project.toolchain = Some("stable".into());
    check.project.validate_environment().unwrap();
    let command = check.project.coverage_command();
    assert_eq!(command.as_std().get_current_dir(), Some(Path::new("/repo")));
    assert_eq!(command.as_std().get_program(), "rustup");
    assert!(command.as_std().get_args().eq(["run", "stable", "cargo"]));
    for key in [
        "CARGO",
        "RUSTC",
        "CARGO_BUILD_RUSTC",
        "LLVM_COV",
        "LLVM_PROFDATA",
    ] {
        assert!(
            command
                .as_std()
                .get_envs()
                .any(|(name, value)| name == key && value.is_none()),
            "{key}"
        );
    }
    let rustc = check.project.command("rustc");
    assert_eq!(rustc.as_std().get_program(), "rustup");
    assert!(rustc.as_std().get_args().eq(["run", "stable", "rustc"]));
}

#[test]
fn clean_target_must_be_authorized_and_cannot_contain_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let roots = Roots::new(vec![root.clone()]).unwrap();
    let workspace = root.join("app");
    fs::create_dir(&workspace).unwrap();
    let metadata = |target: &Path| json!({"workspace_root":workspace,"target_directory":target});
    assert!(roots.clean_target(&metadata(&root)).is_err());
    assert!(
        roots
            .clean_target(&metadata(root.parent().unwrap()))
            .is_err()
    );
    assert!(
        roots
            .clean_target(&metadata(&workspace.join("../other")))
            .is_err()
    );
    let target = workspace.join("target");
    assert_eq!(roots.clean_target(&metadata(&target)).unwrap(), target);
    assert!(roots.clean_target(&metadata(&root.join("other"))).is_err());
    fs::create_dir(&target).unwrap();
    fs::write(target.join("Cargo.toml"), "").unwrap();
    assert!(roots.clean_target(&metadata(&target)).is_err());
}

#[test]
fn verify_format_respects_excluded_members() {
    let data = json!({"packages":[{"name":"a"},{"name":"b"}]});
    assert_eq!(
        super::selected_packages(&data, &["a".into()]).unwrap(),
        ["b"]
    );
    assert!(super::selected_packages(&data, &["a".into(), "b".into()]).is_err());
}

#[tokio::test]
async fn local_path_coverage_fails_closed_when_metadata_cannot_launch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let roots = Roots::new(vec![root.clone()]).unwrap();
    let manifest = root.join("Cargo.toml");
    let mut check: Check =
        serde_json::from_value(json!({"directory":root.join("missing")})).unwrap();
    for all_targets in [false, true] {
        if all_targets {
            fs::create_dir_all(root.join("tools/crap")).unwrap();
            fs::write(root.join("tools/crap/baseline.json"), "{}").unwrap();
        }
        check.all_targets = all_targets;
        let args = check.args(Operation::Crap).unwrap();
        let error = roots
            .measure_crap(&check, &manifest, &json!({}), args, root.clone())
            .await
            .unwrap_err();
        assert!(error.contains("Could not resolve dependencies for CRAP coverage"));
        assert!(!root.join("stderr").exists());
    }
}

#[test]
fn missing_optional_tool_suggests_installation() {
    let binary = "cargo-mcp-test-missing-executable";
    let message = super::require_optional(binary).unwrap_err();
    assert!(message.contains("ask the user"));
    assert!(message.contains(&format!("cargo install {binary} --locked")));
    assert!(super::optional_hint("cargo-nextest").contains("cargo_test"));
    assert!(super::optional_hint("cargo-llvm-cov").contains("llvm-tools-preview"));
}

#[test]
fn fails_on_a_root_that_is_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let valid = dir.path().join("valid");
    fs::create_dir(&valid).unwrap();
    let marker = dir.path().join("Cargo.toml");
    fs::write(&marker, "").unwrap();
    let error = Roots::new(vec![marker.clone(), dir.path().to_path_buf()])
        .err()
        .unwrap();
    assert!(error.contains("Root must be a directory"), "{error}");
    assert!(error.contains("Cargo.toml"), "{error}");
}
