use super::*;

fn summarize(report: &Value, limit: Option<u64>) -> io::Result<Value> {
    super::summarize(report, limit, Path::new("."), &FunctionRecords::new())
}

#[test]
fn diagnostics_reject_files_missing_from_either_side() {
    for (kind, file) in [("source_only", "build.rs"), ("lcov_only", "other.rs")] {
        let mut report = json!({"entries":[{"crap":1,"coverage":100}]});
        report["diagnostics"][kind] = json!({"count":1,"examples":[file]});
        let error = summarize_with_lcov(&report, None, Path::new("."), Path::new("unused"))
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
    let result = summarize_with_lcov(&report, Some(0), root, &lcov).unwrap();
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
            summarize_with_lcov(&report, None, root, &lcov)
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
    )
    .await
    .unwrap();
    assert_eq!(error["stage"], "llvm-cov");
}
