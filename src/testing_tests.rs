use super::*;
use std::fs;

#[test]
fn summarizes_optional_runner_output() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("stdout"), "").unwrap();
    fs::write(
        dir.path().join("stderr"),
        "    Summary [0.1s] 3 tests run: 3 passed, 1 skipped\n",
    )
    .unwrap();
    let mut result = json!({});
    summarize(Operation::Nextest, dir.path(), &mut result).unwrap();
    assert!(
        result["tests"]["summary"]
            .as_str()
            .unwrap()
            .ends_with("3 passed, 1 skipped")
    );

    fs::write(
        dir.path().join("stdout"),
        json!({"data":[{"totals":{
        "lines":{"count":4,"covered":3,"percent":75.0}
    },"files":[{"filename":"large.rs"}]}]})
        .to_string(),
    )
    .unwrap();
    summarize(Operation::Coverage, dir.path(), &mut result).unwrap();
    assert_eq!(result["coverage"]["lines"]["covered"], 3);
    assert!(!result["coverage"].to_string().contains("large.rs"));
}

#[test]
fn rejects_partial_reports_and_counts_benchmark_suites() {
    let dir = tempfile::tempdir().unwrap();
    let stdout = dir.path().join("stdout");
    fs::write(&stdout, "invalid").unwrap();
    let mut result = json!({});
    summarize(Operation::Coverage, dir.path(), &mut result).unwrap();
    assert_eq!(result["coverage_summary_available"], false);
    fs::write(
        &stdout,
        "test result: ok. 0 passed; 0 failed; 1 ignored; 2 measured; 0 filtered out\n",
    )
    .unwrap();
    summarize(Operation::Bench, dir.path(), &mut result).unwrap();
    assert_eq!(result["tests"]["measured"], 2);
    summarize(Operation::Test, dir.path(), &mut result).unwrap();
    assert_eq!(result["tests"]["ignored"], 1);
    summarize(Operation::Build, dir.path(), &mut result).unwrap();
}
