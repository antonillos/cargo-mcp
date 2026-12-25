use super::*;

#[test]
fn object_coverage_selects_newest_rlib_for_the_library_target() {
    let dir = tempfile::tempdir().unwrap();
    let deps = dir.path();
    for name in [
        "libdifferent_lib-aaaa.rlib",
        "libdifferent_lib-bbbb.rlib",
        "libdifferent_lib_extra-cccc.rlib",
        "libpatched_pkg-dddd.rlib",
        "libdifferent_lib-eeee.rmeta",
    ] {
        let file = File::create(deps.join(name)).unwrap();
        if name.ends_with("bbbb.rlib") {
            file.set_modified(std::time::SystemTime::UNIX_EPOCH)
                .unwrap();
        }
    }
    let package = json!({"name":"patched-pkg", "manifest_path":deps.join("Cargo.toml"),
        "targets":[{"kind":["custom-build"],"name":"build-script-build"},
                   {"kind":["lib"],"name":"different-lib"}]});
    let missing = json!({"manifest_path":deps.join("missing/Cargo.toml"),
        "targets":[{"kind":["lib"],"name":"different"}]});
    assert!(
        dependency_objects(deps, deps, &[&package, &missing])
            .unwrap()
            .is_empty()
    );
    for hash in ["aaaa", "bbbb"] {
        std::fs::write(
            deps.join(format!("different_lib-{hash}.d")),
            "target: src/lib.rs src/unused.rs\n",
        )
        .unwrap();
    }
    assert_eq!(
        dependency_objects(deps, deps, &[&package, &missing]).unwrap(),
        [(deps.join("libdifferent_lib-aaaa.rlib"), deps.join("src"))]
    );
    std::fs::remove_file(deps.join("libdifferent_lib-bbbb.rlib")).unwrap();
    std::fs::remove_file(deps.join("different_lib-aaaa.d")).unwrap();
    assert_eq!(
        dependency_objects(deps, deps, &[&package]).unwrap(),
        [(deps.join("libdifferent_lib-aaaa.rlib"), deps.join("src"))]
    );
}

#[test]
fn object_coverage_distinguishes_rlibs_for_packages_with_the_same_lib_name() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let deps = cwd.join("deps");
    std::fs::create_dir(&deps).unwrap();
    let package = |directory: &str, lib: &str| json!({"manifest_path":cwd.join(directory).join("Cargo.toml"), "targets":[{"kind":["lib"],"name":lib}]});
    let first = package("vendor/first package", "same-lib");
    let second = package("vendor/second", "same_lib");
    let packages = [&first, &second];
    let rlib_a = deps.join("libsame_lib-aaaa.rlib");
    let rlib_b = deps.join("libsame_lib-bbbb.rlib");
    let _ = File::create(&rlib_a).unwrap();
    assert!(
        dependency_objects(&deps, cwd, &packages)
            .unwrap()
            .is_empty()
    );
    let _ = File::create(&rlib_b).unwrap();
    assert!(
        dependency_objects(&deps, cwd, &packages)
            .unwrap()
            .is_empty()
    );

    let dep_info_a = deps.join("same_lib-aaaa.d");
    let dep_info_b = deps.join("same_lib-bbbb.d");
    std::fs::write(&dep_info_a, "target: vendor/first\\ package/src/lib.rs\n").unwrap();
    std::fs::write(&dep_info_b, "target: vendor/second/src/lib.rs\n").unwrap();
    assert_eq!(
        dependency_objects(&deps, cwd, &packages).unwrap(),
        [
            (rlib_a.clone(), cwd.join("vendor/first package/src")),
            (rlib_b, cwd.join("vendor/second/src")),
        ]
    );

    std::fs::write(&dep_info_b, "target: vendor/second-extra/src/lib.rs vendor/second/src/included.rs\n\nvendor/second/src/lib.rs:\n").unwrap();
    assert_eq!(
        dependency_objects(&deps, cwd, &packages).unwrap(),
        [(rlib_a, cwd.join("vendor/first package/src"))]
    );
}

#[test]
fn object_coverage_report_passes_each_object_and_only_accepts_argument_errors() {
    let mut report = Command::new("cargo");
    report.args(["llvm-cov", "report"]);
    configure_object_report(
        &mut report,
        Path::new("objects.lcov"),
        &[
            ("libexample-a.rlib".into(), "vendor/example/src".into()),
            ("libanother-b.rlib".into(), "vendor/another/src".into()),
        ],
    );
    assert_eq!(
        report.as_std().get_args().collect::<Vec<_>>(),
        [
            "llvm-cov",
            "report",
            "--lcov",
            "--output-path",
            "objects.lcov",
            "--object",
            "libexample-a.rlib",
            "--object",
            "libanother-b.rlib",
        ]
    );
    assert!(unsupported_object_flag(
        "error: invalid option '--object' for subcommand 'report'"
    ));
    assert!(unsupported_object_flag(
        "error: unexpected argument '--object' found"
    ));
    assert!(!unsupported_object_flag(
        "error: unable to read --object archive"
    ));
    assert!(!unsupported_object_flag(
        "error: unexpected argument '--target' found"
    ));
}

#[test]
fn object_coverage_distinguishes_missing_sources_from_real_zero() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let lcov = root.join("objects.lcov");
    let sources = [root.join("vendor/dep/src")];
    let gated = "./vendor/dep/src/gated.rs";
    let zero = "vendor/dep/src/unused.rs";
    std::fs::write(
        &lcov,
        format!("SF:{zero}\nFN:3,unused\nFNDA:0,unused\nDA:3,0\nend_of_record\n"),
    )
    .unwrap();
    let mut report = json!({
        "diagnostics":{"source_only":{"count":1,"examples":[gated]},"lcov_only":{"count":0}},
        "entries":[
            {"file":gated,"line":8,"coverage":null},
            {"file":zero,"line":3,"function":"unused","cyclomatic":3,"crap":12,"coverage":0}
        ]
    });
    let result = summarize_with_lcov(&report, Some(1), root, &lcov, &sources).unwrap();
    assert_eq!(result["not_compiled"], json!(["vendor/dep/src/gated.rs"]));
    assert_eq!(result["top"][0]["coverage"], 0);
    assert_eq!(
        result["gate"],
        json!({"warnings":1,"limit":1,"passed":true})
    );
    assert!(summarize_with_lcov(&report, None, root, &lcov, &[]).is_err());
    for mismatch in [
        json!({"source_only":{"count":1,"examples":["src/lib.rs"]}}),
        json!({"source_only":{"count":1,"examples":["vendor/dep/src_other/gated.rs"]}}),
        json!({"source_only":{"count":1,"examples":[zero]}}),
        json!({"source_only":{"count":2,"examples":[gated]}}),
        json!({"lcov_only":{"count":1,"examples":["other.rs"]}}),
    ] {
        report["diagnostics"] = mismatch;
        assert!(summarize_with_lcov(&report, None, root, &lcov, &sources).is_err());
    }
}

#[test]
fn object_coverage_fallback_keeps_the_original_report_and_no_exemptions() {
    let output = CoverageOutput {
        status: std::process::ExitStatus::default(),
        lcov: "coverage.lcov".into(),
        sources: Vec::new(),
    };
    let fallback =
        report_failure("error: invalid option '--object' for subcommand 'report'").unwrap();
    let output = output.with_objects("coverage-objects.lcov".into(), fallback);
    assert_eq!(output.lcov, Path::new("coverage.lcov"));
    assert!(output.sources.is_empty());
    assert!(report_failure("error: invalid archive").is_err());
    let improved = output.with_objects(
        "coverage-objects.lcov".into(),
        vec!["vendor/dep/src".into()],
    );
    assert_eq!(improved.lcov, Path::new("coverage-objects.lcov"));
    assert_eq!(improved.sources, [PathBuf::from("vendor/dep/src")]);
}

#[cfg(unix)]
#[tokio::test]
async fn object_coverage_preserves_and_cleans_a_job_private_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let dependencies = || DependencyCoverage {
        report: Command::new("false"),
        target: None,
        profile: None,
        packages: Vec::new(),
    };
    for (program, success) in [("true", true), ("false", false)] {
        let lcov = root.join("coverage.lcov");
        let output =
            run_dependency_coverage(Command::new(program), lcov.clone(), root, dependencies())
                .await
                .unwrap();
        assert_eq!(output.status.success(), success);
        assert_eq!(output.lcov, lcov);
        assert!(output.sources.is_empty());
        assert_eq!(root.read_dir().unwrap().count(), 0);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn object_coverage_runs_the_report_only_when_objects_exist() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path();
    let deps = dependency_artifact_dir(target, None, None);
    std::fs::create_dir_all(&deps).unwrap();
    File::create(deps.join("libexample-a.rlib")).unwrap();
    let package = json!({"manifest_path":target.join("vendor/dep/Cargo.toml"), "targets":[{"kind":["lib"],"name":"example"}]});
    let lcov = target.join("coverage-objects.lcov");
    let dependencies = |program| DependencyCoverage {
        report: Command::new(program),
        target: None,
        profile: None,
        packages: vec![&package],
    };
    assert_eq!(
        dependencies("true")
            .regenerate(target, &lcov)
            .await
            .unwrap(),
        [target.join("vendor/dep/src")]
    );
    assert!(
        dependencies("false")
            .regenerate(target, &lcov)
            .await
            .is_err()
    );
    assert!(
        dependencies("false")
            .regenerate(&target.join("missing"), &lcov)
            .await
            .unwrap()
            .is_empty()
    );
}

fn summarize(report: &Value, limit: Option<u64>) -> io::Result<Value> {
    super::summarize(
        report,
        limit,
        Path::new("."),
        &FunctionRecords::new(),
        &Default::default(),
    )
}

#[test]
fn diagnostics_reject_files_missing_from_either_side() {
    for (kind, file) in [("source_only", "build.rs"), ("lcov_only", "other.rs")] {
        let mut report = json!({"entries":[{"crap":1,"coverage":100}]});
        report["diagnostics"][kind] = json!({"count":1,"examples":[file]});
        let error = summarize_with_lcov(&report, None, Path::new("."), Path::new("unused"), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains(kind));
        assert!(error.contains(file));
    }
}

#[test]
fn compiled_out_requires_a_source_record_without_a_function_record() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let lcov = root.join("coverage.lcov");
    std::fs::write(
        &lcov,
        format!(
            "SF:{}\nFN:3,main\nFN:11,build_stamp\nend_of_record\n",
            root.join("build.rs").display()
        ),
    )
    .unwrap();
    let mut report = json!({
        "diagnostics":{"source_only":{"count":0},"lcov_only":{"count":0}},
        "entries":[
            {"file":"./build.rs","line":3,"crap":1,"coverage":100},
            {"file":"./build.rs","line":11,"crap":1,"coverage":100},
            {"file":"./build.rs","line":18,"crap":null,"coverage":null}
        ]
    });
    let result = summarize_with_lcov(&report, Some(0), root, &lcov, &[]).unwrap();
    assert_eq!(result["status"], "succeeded");
    assert_eq!(
        result["compiled_out"],
        json!([{"file":"./build.rs","line":18}])
    );
    for entry in [
        json!({"file":"./build.rs","line":11,"coverage":null}),
        json!({"file":"./missing.rs","line":18,"coverage":null}),
        json!({"file":"./build.rs","line":18}),
    ] {
        report["entries"][2] = entry;
        assert_eq!(
            summarize_with_lcov(&report, None, root, &lcov, &[])
                .unwrap_err()
                .to_string(),
            "Missing coverage in CRAP report"
        );
    }
}

#[test]
fn respects_threshold_and_baseline_and_rejects_missing_data() {
    let report = json!({"entries":[{"crap":8.0,"coverage":0.0},{"crap":8.01,"cyclomatic":5,"coverage":20.0}]});
    let passed = summarize(&report, Some(1)).unwrap();
    assert_eq!(passed["top"][0]["complexity"], 5);
    assert_eq!(passed["top"][0]["coverage"], 20.0);
    assert_eq!(passed["status"], "succeeded");
    assert_eq!(
        passed["gate"],
        json!({"warnings":1,"limit":1,"passed":true})
    );
    assert_eq!(
        summarize(&report, None).unwrap()["gate"]["passed"],
        Value::Null
    );
    assert_eq!(summarize(&report, Some(0)).unwrap()["status"], "failed");
    assert_eq!(summarize(&report, None).unwrap()["warnings"], 1);
    assert!(summarize(&json!({"entries":[]}), None).is_err());
    for entry in [
        json!({"crap": null, "coverage": 100}),
        json!({"crap": 1, "coverage": null}),
        json!({"crap": 1}),
    ] {
        for limit in [None, Some(0)] {
            let report = json!({"entries":[entry]});
            assert_eq!(
                summarize(&report, limit).unwrap_err().to_string(),
                "Missing coverage in CRAP report"
            );
        }
    }
}

#[test]
fn enforces_project_and_base_budgets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("tools/crap")).unwrap();
    std::fs::create_dir_all(root.join("target/crap")).unwrap();
    let baseline = root.join("tools/crap/baseline.json");
    let base = root.join("base.json");
    let report = root.join("target/crap/report.json");
    let write = |path: &Path, n| {
        std::fs::write(
            path,
            json!({"threshold":8,"max_warnings":{"rust":n}}).to_string(),
        )
        .unwrap()
    };
    write(&baseline, 1);
    write(&base, 0);
    std::fs::write(
        report,
        json!({"entries":[{"crap":9,"coverage":0}]}).to_string(),
    )
    .unwrap();
    enforce(root, None).unwrap();
    assert!(
        enforce(root, Some(&base))
            .unwrap_err()
            .to_string()
            .contains("cannot increase")
    );
    write(&baseline, 0);
    assert!(
        enforce(root, Some(&base))
            .unwrap_err()
            .to_string()
            .contains("exceeded")
    );
    write(&baseline, -1);
    assert!(budget(&baseline).is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn combines_runner_counts_and_analyzer_report() {
    let dir = tempfile::tempdir().unwrap();
    let output = |text: &str| {
        let mut command = Command::new("sh");
        command.args(["-c", r#"printf '%s' "$1""#, "fixture", text]);
        command
    };
    let result = measure(
        output("test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n"),
        output(r#"{"entries":[{"crap":3,"coverage":100}]}"#),
        dir.path(),
        dir.path().to_owned(),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(result["tests"]["passed"], 2);
    assert_eq!(result["warnings"], 0);
    let error = measure(
        Command::new("false"),
        Command::new("true"),
        dir.path(),
        dir.path().to_owned(),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(error["stage"], "llvm-cov");
}
