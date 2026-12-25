use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use tokio::process::Command;

pub struct DependencyCoverage<'a> {
    pub report: Command,
    pub target: Option<String>,
    pub profile: Option<String>,
    pub packages: Vec<&'a Value>,
}

fn rlib_candidates(deps: &Path) -> io::Result<Option<std::fs::ReadDir>> {
    match std::fs::read_dir(deps) {
        Ok(files) => Ok(Some(files)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn candidate_rlib(
    file: std::fs::DirEntry,
    prefix: &str,
) -> io::Result<Option<(std::time::SystemTime, PathBuf)>> {
    if !rlib_matches(&file.file_name().to_string_lossy(), prefix) || !file.file_type()?.is_file() {
        return Ok(None);
    }
    Ok(Some((file.metadata()?.modified()?, file.path())))
}

type Rlib = (std::time::SystemTime, PathBuf);

fn named_rlibs(deps: &Path, lib: &str) -> io::Result<Vec<Rlib>> {
    let prefix = format!("lib{lib}-");
    rlib_candidates(deps)?
        .into_iter()
        .flatten()
        .map(|file| file.and_then(|file| candidate_rlib(file, &prefix)))
        .filter_map(Result::transpose)
        .collect()
}

fn rlib_matches(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix(".rlib"))
        .is_some_and(|hash| !hash.is_empty() && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn library_target(package: &Value) -> Option<&str> {
    package["targets"].as_array()?.iter().find(|target| {
        ["lib", "rlib"].iter().any(|kind| {
            target["kind"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|value| value == kind))
        })
    })?["name"]
        .as_str()
}

fn dep_info_path(rlib: &Path) -> PathBuf {
    let stem = rlib.file_stem().unwrap_or_default().to_string_lossy();
    let stem = stem.strip_prefix("lib").unwrap_or(&stem);
    rlib.with_file_name(format!("{stem}.d"))
}

fn read_dep_info(rlib: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(dep_info_path(rlib)) {
        Ok(info) => Ok(Some(info)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn dep_info_crate_input(info: &str) -> Option<String> {
    let (_, inputs) = info.lines().next()?.split_once(": ")?;
    let mut path = String::new();
    for piece in inputs.trim_start().split_inclusive(' ') {
        if let Some(prefix) = piece.strip_suffix("\\ ") {
            path.push_str(prefix);
            path.push(' ');
        } else {
            path.push_str(piece.strip_suffix(' ').unwrap_or(piece));
            return Some(path);
        }
    }
    None
}

fn dep_info_owner(info: &str, cwd: &Path, sources: &[PathBuf]) -> Option<usize> {
    // Match the crate input, not a later include! from another package.
    let input = cwd.join(dep_info_crate_input(info)?);
    if input
        .components()
        .any(|part| part == std::path::Component::ParentDir)
    {
        return None;
    }
    let mut owners = sources.iter().enumerate().filter(|(_, source)| {
        source
            .parent()
            .is_some_and(|package| input.starts_with(package))
    });
    let (owner, _) = owners.next()?;
    owners.next().is_none().then_some(owner)
}

fn rlib_owner(
    rlib: &Path,
    cwd: &Path,
    sources: &[PathBuf],
    single_candidate: bool,
) -> io::Result<Option<usize>> {
    Ok(match read_dep_info(rlib)? {
        Some(info) => dep_info_owner(&info, cwd, sources),
        None => (single_candidate && sources.len() == 1).then_some(0),
    })
}

fn owned_rlibs(
    candidates: Vec<Rlib>,
    cwd: &Path,
    sources: &[PathBuf],
) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    let single_candidate = candidates.len() == 1;
    let mut by_owner = vec![None; sources.len()];
    for rlib in candidates {
        if let Some(owner) = rlib_owner(&rlib.1, cwd, sources, single_candidate)? {
            by_owner[owner] = by_owner[owner].take().max(Some(rlib));
        }
    }
    Ok(by_owner
        .into_iter()
        .zip(sources)
        .filter_map(|(rlib, source)| rlib.map(|(_, path)| (path, source.clone())))
        .collect())
}

fn dependency_objects(
    deps: &Path,
    cwd: &Path,
    packages: &[&Value],
) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    let mut packages_by_lib = std::collections::BTreeMap::<_, Vec<_>>::new();
    for package in packages {
        let Some((lib, manifest)) = library_target(package).zip(package["manifest_path"].as_str())
        else {
            continue;
        };
        packages_by_lib
            .entry(lib.replace('-', "_"))
            .or_default()
            .push(Path::new(manifest).with_file_name("src"));
    }
    let mut objects = Vec::new();
    for (lib, sources) in packages_by_lib {
        objects.extend(owned_rlibs(named_rlibs(deps, &lib)?, cwd, &sources)?);
    }
    Ok(objects)
}

fn configure_object_report(command: &mut Command, lcov: &Path, objects: &[(PathBuf, PathBuf)]) {
    command.args(["--lcov", "--output-path"]).arg(lcov);
    for (object, _) in objects {
        command.arg("--object").arg(object);
    }
}

fn unsupported_object_flag(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        line.contains("--object")
            && [
                "unexpected argument",
                "unrecognized option",
                "unknown option",
                "unknown argument",
                "invalid option",
            ]
            .iter()
            .any(|message| line.contains(message))
    })
}

fn dependency_artifact_dir(target: &Path, triple: Option<&str>, profile: Option<&str>) -> PathBuf {
    let triple = triple
        .and_then(|value| Path::new(value).file_stem())
        .unwrap_or_default();
    let profile = match profile {
        None | Some("dev" | "test") => "debug",
        Some("release" | "bench") => "release",
        Some(profile) => profile,
    };
    target.join(triple).join(profile).join("deps")
}

fn report_failure(diagnostic: &str) -> io::Result<Vec<PathBuf>> {
    if unsupported_object_flag(diagnostic) {
        return Ok(Vec::new());
    }
    Err(io::Error::other(format!(
        "CRAP object report generation failed: {}",
        diagnostic.trim()
    )))
}

async fn run_object_report(
    mut report: Command,
    target: &Path,
    lcov: &Path,
    objects: Vec<(PathBuf, PathBuf)>,
) -> io::Result<Vec<PathBuf>> {
    configure_object_report(&mut report, lcov, &objects);
    let stderr = lcov.with_extension("stderr");
    report
        .stdout(std::process::Stdio::null())
        .stderr(File::create(&stderr)?);
    report.env("CARGO_LLVM_COV_TARGET_DIR", target);
    if crate::jobs::run(report).await?.success() {
        return Ok(objects.into_iter().map(|(_, source)| source).collect());
    }
    report_failure(&std::fs::read_to_string(stderr)?)
}

impl DependencyCoverage<'_> {
    async fn regenerate(self, target: &Path, lcov: &Path) -> io::Result<Vec<PathBuf>> {
        let deps = dependency_artifact_dir(target, self.target.as_deref(), self.profile.as_deref());
        let cwd = self
            .report
            .as_std()
            .get_current_dir()
            .unwrap_or_else(|| Path::new("."));
        let objects = dependency_objects(&deps, cwd, &self.packages)?;
        if objects.is_empty() {
            return Ok(Vec::new());
        }
        run_object_report(self.report, target, lcov, objects).await
    }
}

struct CoverageOutput {
    status: std::process::ExitStatus,
    lcov: PathBuf,
    sources: Vec<PathBuf>,
}

impl CoverageOutput {
    fn with_objects(self, regenerated: PathBuf, sources: Vec<PathBuf>) -> Self {
        if sources.is_empty() {
            return self;
        }
        Self {
            lcov: regenerated,
            sources,
            ..self
        }
    }
}

async fn run_dependency_coverage(
    mut coverage: Command,
    lcov: PathBuf,
    directory: &Path,
    dependencies: DependencyCoverage<'_>,
) -> io::Result<CoverageOutput> {
    let target = tempfile::tempdir_in(directory)?;
    coverage.env("CARGO_LLVM_COV_TARGET_DIR", target.path());
    let status = crate::jobs::run(coverage).await?;
    let output = CoverageOutput {
        status,
        lcov,
        sources: Vec::new(),
    };
    let result = regenerate_coverage(output, directory, target.path(), dependencies).await;
    tokio::task::spawn_blocking(move || drop(target)).await?;
    result
}

async fn regenerate_coverage(
    output: CoverageOutput,
    directory: &Path,
    target: &Path,
    dependencies: DependencyCoverage<'_>,
) -> io::Result<CoverageOutput> {
    if !output.status.success() {
        return Ok(output);
    }
    let regenerated = directory.join("coverage-objects.lcov");
    let sources = dependencies.regenerate(target, &regenerated).await?;
    Ok(output.with_objects(regenerated, sources))
}

async fn run_measurement_coverage(
    coverage: Command,
    lcov: PathBuf,
    directory: &Path,
    dependencies: Option<DependencyCoverage<'_>>,
) -> io::Result<CoverageOutput> {
    match dependencies {
        Some(dependencies) => {
            run_dependency_coverage(coverage, lcov, directory, dependencies).await
        }
        None => {
            let status = crate::jobs::run_coverage(coverage).await?;
            Ok(CoverageOutput {
                status,
                lcov,
                sources: Vec::new(),
            })
        }
    }
}

pub async fn measure(
    mut coverage: Command,
    mut analyzer: Command,
    root: &Path,
    directory: PathBuf,
    baseline: Option<PathBuf>,
    dependencies: Option<DependencyCoverage<'_>>,
) -> io::Result<Value> {
    let lcov = directory.join("coverage.lcov");
    let (stdout, stderr) = configure_coverage(&mut coverage, &directory, &lcov)?;
    let CoverageOutput {
        status,
        lcov,
        sources,
    } = run_measurement_coverage(coverage, lcov, &directory, dependencies).await?;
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
        let mut result = read_measurement(&directory, &root, baseline, &lcov, &sources)?;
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
fn read_measurement(
    directory: &Path,
    root: &Path,
    baseline: Option<PathBuf>,
    lcov: &Path,
    sources: &[PathBuf],
) -> io::Result<Value> {
    let report = serde_json::from_reader(BufReader::new(File::open(directory.join("stdout"))?))?;
    let limit = baseline.as_deref().map(budget).transpose()?;
    let mut result = summarize_with_lcov(&report, limit, root, lcov, sources)?;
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
    let result = summarize_with_lcov(&report, Some(limit), root, &lcov, &[])?;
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

fn missing_files(report: &Value, kind: &str) -> io::Result<()> {
    let mismatch = &report["diagnostics"][kind];
    if let Some(count @ 1..) = mismatch["count"].as_u64() {
        return Err(io::Error::other(format!(
            "Incomplete CRAP measurement: {kind} contains {count} files: {}",
            mismatch["examples"]
        )));
    }
    Ok(())
}

fn uncompiled_sources(
    report: &Value,
    root: &Path,
    sources: &[PathBuf],
    records: &FunctionRecords,
) -> io::Result<std::collections::BTreeSet<PathBuf>> {
    let diagnostic = &report["diagnostics"]["source_only"];
    let mut omitted = std::collections::BTreeSet::new();
    for file in diagnostic["examples"].as_array().into_iter().flatten() {
        let Some(file) = file
            .as_str()
            .map(|file| relative_source(root, Path::new(file)))
        else {
            continue;
        };
        if !records.contains_key(&file) && sources.iter().any(|source| file.starts_with(source)) {
            omitted.insert(file);
        }
    }
    // Examples can be truncated. Never assume the unlisted files are also safe.
    if diagnostic["count"].as_u64().unwrap_or_default() != omitted.len() as u64 {
        missing_files(report, "source_only")?;
    }
    Ok(omitted)
}

fn measurement_records(
    report: &Value,
    root: &Path,
    lcov: &Path,
    sources: &[PathBuf],
) -> io::Result<FunctionRecords> {
    let has_null_coverage = report["entries"]
        .as_array()
        .is_some_and(|entries| entries.iter().any(explicit_null_coverage));
    if has_null_coverage || !sources.is_empty() {
        return function_records(root, lcov);
    }
    Ok(FunctionRecords::new())
}

fn summarize_with_lcov(
    report: &Value,
    limit: Option<u64>,
    root: &Path,
    lcov: &Path,
    sources: &[PathBuf],
) -> io::Result<Value> {
    missing_files(report, "lcov_only")?;
    if sources.is_empty() {
        missing_files(report, "source_only")?;
    }
    let records = measurement_records(report, root, lcov, sources)?;
    let sources: Vec<_> = sources
        .iter()
        .map(|source| relative_source(root, source))
        .collect();
    let not_compiled = uncompiled_sources(report, root, &sources, &records)?;
    let mut result = summarize(report, limit, root, &records, &not_compiled)?;
    if !sources.is_empty() {
        result["not_compiled"] = json!(not_compiled);
    }
    Ok(result)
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
    not_compiled: &std::collections::BTreeSet<PathBuf>,
) -> io::Result<Value> {
    let entries = report["entries"]
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| io::Error::other("Empty CRAP report"))?;
    let mut findings = Vec::new();
    let mut omitted = Vec::new();
    let measured = entries.iter().filter(|entry| {
        !entry["file"]
            .as_str()
            .is_some_and(|file| not_compiled.contains(&relative_source(root, Path::new(file))))
    });
    for entry in measured {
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
