use crate::project::Operation;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{self, BufReader};
use std::path::Path;

pub fn summarize(operation: Operation, directory: &Path, result: &mut Value) -> io::Result<()> {
    match operation {
        Operation::Test | Operation::Bench => test_counts(&directory.join("stdout"), result),
        Operation::Nextest => nextest_summary(directory, result),
        Operation::Coverage if result["stderr"].is_null() => coverage_summary(directory, result),
        _ => Ok(()),
    }
}

fn nextest_summary(directory: &Path, result: &mut Value) -> io::Result<()> {
    let mut summary = None;
    for stream in ["stdout", "stderr"] {
        scan(directory, stream, |line| {
            let line = line.trim();
            if line.starts_with("Summary") {
                summary = Some(line[..line.floor_char_boundary(512)].to_owned());
            }
        })?;
    }
    if let Some(summary) = summary {
        result["tests"] = json!({"summary":summary});
    }
    Ok(())
}
fn coverage_summary(directory: &Path, result: &mut Value) -> io::Result<()> {
    const MAX_REPORT: u64 = 4 * 1024 * 1024;
    let file = File::open(directory.join("stdout"))?;
    if file.metadata()?.len() <= MAX_REPORT
        && let Ok(report) = serde_json::from_reader::<_, Value>(BufReader::new(file))
        && let Some(totals) = report.pointer("/data/0/totals")
    {
        result["coverage"] = coverage_totals(totals);
    } else {
        result["coverage_summary_available"] = json!(false);
    }
    Ok(())
}
fn coverage_totals(totals: &Value) -> Value {
    let mut coverage = json!({});
    for key in ["lines", "functions", "regions", "branches"] {
        if let Some(metric) = totals.get(key) {
            coverage[key] = json!({"count":metric["count"],"covered":metric["covered"],"percent":metric["percent"]});
        }
    }
    coverage
}
pub fn test_counts(path: &Path, result: &mut Value) -> io::Result<()> {
    let mut counts = [0_u64; 5];
    let mut suites = 0;
    scan_file(path, |line| {
        let Some(totals) = line
            .strip_prefix("test result: ")
            .and_then(|line| line.split_once(". "))
            .map(|(_, totals)| totals)
        else {
            return;
        };
        suites += 1;
        for (field, count) in totals.split("; ").zip(&mut counts) {
            if let Some(value) = field
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok())
            {
                *count = count.saturating_add(value);
            }
        }
    })?;
    if suites > 0 {
        let [passed, failed, ignored, measured, filtered_out] = counts;
        result["tests"] = json!({
            "suites": suites, "passed": passed, "failed": failed,
            "ignored": ignored, "measured": measured, "filtered_out": filtered_out
        });
    }

    Ok(())
}

fn scan(directory: &Path, stream: &str, visit: impl FnMut(&str)) -> io::Result<()> {
    scan_file(&directory.join(stream), visit)
}

fn scan_file(path: &Path, mut visit: impl FnMut(&str)) -> io::Result<()> {
    crate::diagnostics::scan_lines(File::open(path)?, 8192, |line| {
        if let Ok(text) = std::str::from_utf8(line) {
            visit(text);
        }
    })?;
    Ok(())
}

#[cfg(test)]
#[path = "testing_tests.rs"]
mod tests;
