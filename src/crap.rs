use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader};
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
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut result = read_measurement(&directory, root.as_path(), baseline)?;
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
fn read_measurement(directory: &Path, root: &Path, baseline: Option<PathBuf>) -> io::Result<Value> {
    let report = serde_json::from_reader(BufReader::new(File::open(directory.join("stdout"))?))?;
    let limit = baseline.as_deref().map(budget).transpose()?;
    let mut result = summarize_with_lcov(&report, limit, root, &directory.join("coverage.lcov"))?;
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
    let lcov = root.join("target/crap/coverage.lcov");
    let result = summarize_with_lcov(&report, Some(limit), root, &lcov)?;
    println!("{result}");
    if result["status"] == "failed" {
        return Err(io::Error::other("CRAP warning budget exceeded"));
    }
    Ok(())
}

type FunctionRecords = HashMap<PathBuf, HashSet<u64>>;

fn relative_source(root: &Path, file: &Path) -> PathBuf {
    file.strip_prefix(root)
        .unwrap_or(file)
        .components()
        .filter(|component| *component != std::path::Component::CurDir)
        .collect()
}

fn function_records(root: &Path, lcov: &Path) -> io::Result<FunctionRecords> {
    let mut records = FunctionRecords::new();
    let mut file = None;
    for record in BufReader::new(File::open(lcov)?).lines() {
        let record = record?;
        if let Some(source) = record.strip_prefix("SF:") {
            let source = relative_source(root, Path::new(source));
            records.entry(source.clone()).or_default();
            file = Some(source);
        } else if record == "end_of_record" {
            file = None;
        } else if let Some((file, line)) = file.as_ref().zip(function_line(&record)) {
            records.entry(file.clone()).or_default().insert(line);
        }
    }
    Ok(records)
}

fn function_line(record: &str) -> Option<u64> {
    let line = if let Some(fields) = record.strip_prefix("FN:") {
        fields.split_once(',')?.0
    } else {
        // LCOV 2.2 aliases use FNDA/FNA; FNL carries the function range.
        record.strip_prefix("FNL:")?.split(',').nth(1)?
    };
    line.parse().ok()
}

fn validate_files(report: &Value) -> io::Result<()> {
    let diagnostics = &report["diagnostics"];
    for kind in ["source_only", "lcov_only"] {
        let mismatch = &diagnostics[kind];
        if let Some(count @ 1..) = mismatch["count"].as_u64() {
            return Err(io::Error::other(format!(
                "Incomplete CRAP measurement: {kind} contains {count} files: {}",
                mismatch["examples"]
            )));
        }
    }
    Ok(())
}

fn summarize_with_lcov(
    report: &Value,
    limit: Option<u64>,
    root: &Path,
    lcov: &Path,
) -> io::Result<Value> {
    validate_files(report)?;
    let has_null_coverage = report["entries"]
        .as_array()
        .is_some_and(|entries| entries.iter().any(explicit_null_coverage));
    let records = if has_null_coverage {
        function_records(root, lcov)?
    } else {
        FunctionRecords::new()
    };
    summarize(report, limit, root, &records)
}

fn explicit_null_coverage(entry: &Value) -> bool {
    entry.get("coverage") == Some(&Value::Null)
}

fn compiled_out(entry: &Value, root: &Path, records: &FunctionRecords) -> bool {
    let source = entry["file"]
        .as_str()
        .map(|file| relative_source(root, Path::new(file)));
    source
        .as_ref()
        .and_then(|file| records.get(file))
        .zip(entry["line"].as_u64())
        .is_some_and(|(lines, line)| !lines.contains(&line))
}

fn summarize(
    report: &Value,
    limit: Option<u64>,
    root: &Path,
    records: &FunctionRecords,
) -> io::Result<Value> {
    let entries = report["entries"]
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| io::Error::other("Empty CRAP report"))?;
    let mut findings = Vec::new();
    let mut omitted = Vec::new();
    for entry in entries {
        if explicit_null_coverage(entry) && compiled_out(entry, root, records) {
            omitted.push(json!({"file":entry["file"],"line":entry["line"]}));
            continue;
        }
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
        "top":top,"truncated":count>5,"compiled_out":omitted}))
}

#[cfg(test)]
#[path = "crap_tests.rs"]
mod tests;
