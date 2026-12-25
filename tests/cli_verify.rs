use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn fixture(root: &Path, manifest: &str, source: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::write(root.join("src/lib.rs"), source).unwrap();
}

fn verify(root: &Path, flags: &[&str]) -> (Option<i32>, Value, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-mcp"))
        .env("CARGO_NET_OFFLINE", "true")
        .args(["verify", "--directory"])
        .arg(root)
        .args(["--locked", "--all-targets", "--deny-warnings"])
        .args(flags)
        .output()
        .unwrap();
    let result = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("expected verification JSON: {error}; output: {output:?}"));
    (
        output.status.code(),
        result,
        String::from_utf8(output.stderr).unwrap(),
    )
}

const MANIFEST: &str = "[package]\nname = 'consumer'\nversion = '0.1.0'\nedition = '2024'\n";

#[test]
fn cli_verify_returns_the_shared_result_and_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fixture(
        root,
        MANIFEST,
        "#[test]\nfn passes() {}\n\n#[test]\n#[should_panic]\nfn fails() {}\n",
    );
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = 'consumer'\nversion = '0.1.0'\n",
    )
    .unwrap();
    let (code, result, stderr) = verify(root, &["--test-filter", "passes"]);
    assert_eq!(code, Some(0), "{result}: {stderr}");
    assert_eq!(result["status"], "succeeded");
    assert!(result["execution_id"].is_string());
    assert!(result["duration_ms"].is_u64());
    let stages = result["stages"].as_array().unwrap();
    assert_eq!(
        stages
            .iter()
            .map(|stage| stage["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["fmt", "clippy", "test"]
    );
    assert_eq!(stages[2]["tests"]["passed"], 1);

    let (code, result, _) = verify(root, &["--test-filter", "fails"]);
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["status"], "failed");
    assert_eq!(result["stages"][2]["tests"]["failed"], 1);
}

#[test]
fn cli_verify_rejects_relative_directories() {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-mcp"))
        .args(["verify", "--directory", "."])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--directory must be an absolute path")
    );
}

#[test]
fn cli_verify_measures_a_patched_dependency_and_enforces_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fixture(
        root,
        &format!(
            "{MANIFEST}\n[dependencies]\nfixture-vendor = '0.1.0'\n\n[patch.crates-io]\nfixture-vendor = {{ path = 'vendor/fixture-vendor' }}\n"
        ),
        "pub fn value() -> i32 {\n    fixture_vendor::branch(0)\n}\n\n#[test]\nfn uses_vendor() {\n    assert_eq!(value(), 0);\n}\n",
    );
    // Nine decisions exceed the CRAP threshold even at full coverage.
    let branches: String = (0..9)
        .map(|bit| 1 << bit)
        .map(|mask| format!("    if input & {mask} != 0 {{\n        result += {mask};\n    }}\n"))
        .collect();
    fixture(
        &root.join("vendor/fixture-vendor"),
        "[package]\nname = 'fixture-vendor'\nversion = '0.1.0'\nedition = '2024'\n",
        &format!(
            "pub fn branch(input: i32) -> i32 {{\n    let mut result = 0;\n{branches}    result\n}}\n"
        ),
    );
    fs::write(root.join("Cargo.lock"), "version = 4\n\n[[package]]\nname = 'consumer'\nversion = '0.1.0'\ndependencies = [\n 'fixture-vendor',\n]\n\n[[package]]\nname = 'fixture-vendor'\nversion = '0.1.0'\n").unwrap();
    fs::create_dir_all(root.join("tools/crap")).unwrap();
    let baseline = root.join("tools/crap/baseline.json");
    fs::write(&baseline, r#"{"threshold":8,"max_warnings":{"rust":0}}"#).unwrap();
    let (code, result, stderr) = verify(root, &["--crap"]);
    assert_eq!(code, Some(1), "{result}: {stderr}");
    let stage = &result["stages"][2];
    if let Some(error) = stage["error"].as_str()
        && (error.contains("is not on the MCP server PATH") || error.contains("llvm-tools-preview"))
    {
        assert!(stderr.contains(error), "{stderr}");
        return;
    }
    assert_eq!(stage["gate"]["passed"], false, "{result}: {stderr}");
    assert_eq!(
        stage["local_path_coverage"]["packages"],
        serde_json::json!(["fixture-vendor"])
    );
    let vendor_file = Path::new("vendor/fixture-vendor/src/lib.rs");
    assert!(
        stage["top"].as_array().unwrap().iter().any(|entry| {
            entry["function"] == "branch"
                && Path::new(entry["file"].as_str().unwrap()).ends_with(vendor_file)
        }),
        "{result}"
    );
    assert!(
        !stage["not_compiled"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|entry| { Path::new(entry.as_str().unwrap()).ends_with(vendor_file) })
    );

    fs::write(baseline, r#"{"threshold":8,"max_warnings":{"rust":10}}"#).unwrap();
    let (code, result, stderr) = verify(root, &["--crap"]);
    assert_eq!(code, Some(0), "{result}: {stderr}");
    assert_eq!(result["stages"][2]["gate"]["passed"], true);
}
