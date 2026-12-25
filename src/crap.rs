use serde_json::{Value, json};
use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use tokio::process::Command;

pub async fn measure(
    mut coverage: Command,
    mut analyzer: Command,
    root: &Path,
    directory: PathBuf,
    baseline: Option<PathBuf>,
) -> io::Result<Value> {
    let lcov = directory.join("coverage.lcov");
    let (stdout, stderr) = configure_coverage(&mut coverage, &directory, &lcov)?;
    let status = crate::jobs::run_coverage(coverage).await?;
    if !status.success() {
        let mut result = json!({"status":"failed","stage":"llvm-cov","exit_code":status.code()});
        crate::project::add_llvm_hint(&directory, &mut result);
        return Ok(result);
    }
    configure_analyzer(&mut analyzer, root, &lcov, stdout, stderr);
    let status = crate::jobs::run(analyzer).await?;
    if !matches!(status.code(), Some(0 | 1)) {
        return Ok(json!({"status":"failed","stage":"crap","exit_code":status.code()}));
    }
    tokio::task::spawn_blocking(move || {
        let mut result = read_measurement(&directory, baseline)?;
        result["exit_code"] = json!(status.code());
        result["report_path"] = json!(directory.join("stdout"));
        Ok(result)
    })
    .await?
}

fn configure_coverage(
    coverage: &mut Command,
    directory: &Path,
    lcov: &Path,
) -> io::Result<(File, File)> {
    let stdout = File::create(directory.join("stdout"))?;
    let stderr = File::create(directory.join("stderr"))?;
    coverage
        .args(["--lcov", "--output-path"])
        .arg(lcov)
        .stdout(stderr.try_clone()?)
        .stderr(stderr.try_clone()?);
    Ok((stdout, stderr))
}
fn configure_analyzer(
    analyzer: &mut Command,
    root: &Path,
    lcov: &Path,
    stdout: File,
    stderr: File,
) {
    analyzer
        .arg("crap")
        .arg("--path")
        .arg(root)
        .arg("--lcov")
        .arg(lcov)
        .args([
            "--exclude",
            "**/*_tests.rs",
            "--threshold",
            "8",
            "--format",
            "json",
        ])
        .stdout(stdout)
        .stderr(stderr);
}
fn read_measurement(directory: &Path, baseline: Option<PathBuf>) -> io::Result<Value> {
    let report = serde_json::from_reader(BufReader::new(File::open(directory.join("stdout"))?))?;
    let limit = baseline.as_deref().map(budget).transpose()?;
    let mut result = summarize(&report, limit)?;
    crate::testing::test_counts(&directory.join("stderr"), &mut result)?;
    Ok(result)
}
fn budget(path: &Path) -> io::Result<u64> {
    let config: Value = serde_json::from_reader(File::open(path)?)?;
    config["max_warnings"]["rust"]
        .as_u64()
        .filter(|_| config["threshold"].as_f64() == Some(8.0))
        .ok_or_else(|| io::Error::other("Invalid CRAP baseline"))
}

fn load_report(root: &Path) -> io::Result<Value> {
    Ok(serde_json::from_reader(BufReader::new(File::open(
        root.join("target/crap/report.json"),
    )?))?)
}
pub fn enforce(root: &Path, base: Option<&Path>) -> io::Result<()> {
    let limit = budget(&root.join("tools/crap/baseline.json"))?;
    if limit > base.map(budget).transpose()?.unwrap_or(u64::MAX) {
        return Err(io::Error::other("CRAP warning budget cannot increase"));
    }
    let report = load_report(root)?;
    let result = summarize(&report, Some(limit))?;
    println!("{result}");
    if result["status"] == "failed" {
        return Err(io::Error::other("CRAP warning budget exceeded"));
    }
    Ok(())
}

fn summarize(report: &Value, limit: Option<u64>) -> io::Result<Value> {
    let entries = report["entries"]
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| io::Error::other("Empty CRAP report"))?;
    let mut findings = Vec::new();
    for entry in entries {
        if !entry["coverage"].is_number() {
            return Err(io::Error::other("Missing coverage in CRAP report"));
        }
        let score = entry["crap"]
            .as_f64()
            .ok_or_else(|| io::Error::other("Missing coverage in CRAP report"))?;
        if score > 8.0 {
            findings.push((score, entry));
        }
    }
    findings.sort_by(|a, b| b.0.total_cmp(&a.0));
    let count = findings.len();
    let top: Vec<_> = findings
        .iter()
        .take(5)
        .map(|(score, entry)| {
            json!({
                "function":entry["function"],"file":entry["file"],"line":entry["line"],
                "crap":score,"complexity":entry["cyclomatic"],"coverage":entry["coverage"]
            })
        })
        .collect();
    let failed = limit.is_some_and(|max| count as u64 > max);
    Ok(json!({"status":if failed {"failed"} else {"succeeded"},
        "threshold":8,"functions":entries.len(),"warnings":count,"max_warnings":limit,
        "gate":{"warnings":count,"limit":limit,"passed":limit.map(|_| !failed)},
        "top":top,"truncated":count>5}))
}

#[cfg(test)]
#[path = "crap_tests.rs"]
mod tests;
