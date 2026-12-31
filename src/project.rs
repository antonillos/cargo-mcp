use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::process::Command;

pub const ALLOWED_ENV: &[&str] = &["CARGO_BUILD_JOBS", "CARGO_TERM_COLOR", "RUST_BACKTRACE"];

pub(crate) fn require_optional(binary: &str) -> Result<(), String> {
    if on_path(binary) {
        return Ok(());
    }
    let alternative = optional_hint(binary);
    Err(format!(
        "{binary} is not on the MCP server PATH. If already installed, expose it to the client and restart it. Otherwise ask the user whether to install it with `cargo install {binary} --locked`.{alternative}"
    ))
}

fn optional_hint(binary: &str) -> &'static str {
    match binary {
        "cargo-nextest" => " Use cargo_test for the standard runner.",
        "cargo-llvm-cov" => " Coverage also requires the llvm-tools-preview Rust component.",
        _ => "",
    }
}

fn cargo_path() -> Option<OsString> {
    effective_path(
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("CARGO_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

fn effective_path(
    path: Option<&OsStr>,
    cargo_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<OsString> {
    let cargo_bin = cargo_home
        .map(Path::new)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("bin"))
        .or_else(|| {
            home.map(Path::new)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join(".cargo").join("bin"))
        });
    if let Some(cargo_bin) = cargo_bin {
        let mut dirs: Vec<_> = path
            .filter(|value| !value.is_empty())
            .into_iter()
            .flat_map(std::env::split_paths)
            .collect();
        if !dirs.contains(&cargo_bin) {
            dirs.push(cargo_bin);
            if let Ok(joined) = std::env::join_paths(dirs) {
                return Some(joined);
            }
        }
    }
    path.map(OsStr::to_os_string)
}

pub fn on_path(name: &str) -> bool {
    use std::fs;
    let Some(path) = cargo_path() else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let path = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        fs::metadata(path).is_ok_and(|m| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                m.is_file() && m.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            m.is_file()
        })
    })
}

#[derive(Clone, Deserialize, JsonSchema)]
pub struct Project {
    /// Absolute directory under a configured root.
    directory: PathBuf,
    /// Relative to directory or absolute.
    manifest_path: Option<PathBuf>,
    toolchain: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Deserialize, serde::Serialize, JsonSchema)]
enum StyleEdition {
    #[serde(rename = "2015")]
    Rust2015,
    #[serde(rename = "2018")]
    Rust2018,
    #[serde(rename = "2021")]
    Rust2021,
    #[serde(rename = "2024")]
    Rust2024,
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Check {
    #[serde(flatten)]
    project: Project,
    #[serde(default)]
    pub background: bool,
    pub timeout_seconds: Option<std::num::NonZeroU32>,
    #[serde(default)]
    program_args: Vec<String>,
    bin: Option<String>,
    example: Option<String>,
    #[serde(default)]
    deny_warnings: bool,
    test_filter: Option<String>,
    #[serde(default)]
    continue_on_failure: bool,
    /// Run tests under LLVM coverage and apply CRAP during verify.
    #[serde(default)]
    crap: bool,
    #[serde(default)]
    workspace: bool,
    #[serde(default)]
    packages: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default)]
    all_features: bool,
    #[serde(default)]
    no_default_features: bool,
    #[serde(default)]
    all_targets: bool,
    target: Option<String>,
    profile: Option<String>,
    /// Rustfmt style edition for this call. Defaults to the project's configuration.
    style_edition: Option<StyleEdition>,
    #[serde(default)]
    locked: bool,
    #[serde(default)]
    offline: bool,
    #[serde(default)]
    frozen: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Check,
    Build,
    Clean,
    Run,
    Fmt,
    FmtCheck,
    Clippy,
    Test,
    Nextest,
    Bench,
    Coverage,
    Crap,
    Verify,
}

impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Build => "build",
            Self::Clean => "clean",
            Self::Run => "run",
            Self::Fmt | Self::FmtCheck => "fmt",
            Self::Clippy => "clippy",
            Self::Test => "test",
            Self::Nextest => "nextest",
            Self::Bench => "bench",
            Self::Coverage | Self::Crap => "llvm-cov",
            Self::Verify => "verify",
        }
    }

    fn require_optional_tools(self) -> Result<(), String> {
        match self {
            Self::Nextest => require_optional("cargo-nextest"),
            Self::Coverage => require_optional("cargo-llvm-cov"),
            Self::Crap => {
                require_optional("cargo-llvm-cov").and_then(|()| require_optional("cargo-crap"))
            }
            _ => Ok(()),
        }
    }

    fn initial_args(self) -> Vec<String> {
        let mut args = vec![self.name().into()];
        match self {
            Operation::Nextest => args.push("run".into()),
            Operation::Coverage => args.extend(["--json".into(), "--summary-only".into()]),
            _ => {}
        }
        if self.diagnostics() {
            args.push("--message-format=json".into());
        }
        if self == Operation::FmtCheck {
            args.push("--check".into());
        }
        args
    }
    fn diagnostics(self) -> bool {
        matches!(
            self,
            Self::Check | Self::Build | Self::Run | Self::Clippy | Self::Test | Self::Bench
        )
    }
}

fn local_path_packages(metadata: &Value) -> impl Iterator<Item = &Value> {
    let members = metadata["workspace_members"].as_array();
    metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|package| package.get("source") == Some(&Value::Null))
        .filter(move |package| !members.is_some_and(|ids| ids.contains(&package["id"])))
}

fn crap_coverage_args(
    packages: &[String],
    all_targets: bool,
) -> impl Iterator<Item = &'static str> {
    ["--include-build-script"]
        .into_iter()
        .chain((!packages.is_empty()).then_some("--no-rustc-wrapper"))
        .chain((!all_targets).then_some("--all-targets"))
}

fn dependency_coverage<'a>(
    check: &Check,
    manifest: &Path,
    args: &[String],
    metadata: &'a Value,
) -> (Vec<String>, Option<crate::crap::DependencyCoverage<'a>>) {
    let local_packages: Vec<_> = local_path_packages(metadata).collect();
    let packages: Vec<_> = local_packages
        .iter()
        .filter_map(|package| package["name"].as_str().map(str::to_owned))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let dependencies = (!local_packages.is_empty()).then(|| {
        let mut report = check.project.coverage_command();
        report
            .args([
                "llvm-cov",
                "report",
                "--include-build-script",
                "--manifest-path",
            ])
            .arg(manifest)
            .args(args.iter().filter(|arg| report_context_arg(arg)));
        crate::crap::DependencyCoverage {
            report,
            target: check.target.clone(),
            profile: check.profile.clone(),
            packages: local_packages,
        }
    });
    (packages, dependencies)
}

fn report_context_arg(arg: &str) -> bool {
    matches!(arg, "--workspace" | "--locked" | "--offline" | "--frozen")
        || ["--package=", "--target=", "--profile="]
            .iter()
            .any(|flag| arg.starts_with(flag))
}

fn selected_packages(data: &Value, exclude: &[String]) -> Result<Vec<String>, String> {
    let names: Vec<_> = data["packages"]
        .as_array()
        .ok_or("Missing packages")?
        .iter()
        .filter_map(|pkg| pkg["name"].as_str())
        .map(str::to_owned)
        .collect();
    if exclude.iter().any(|name| !names.contains(name)) {
        return Err("verify requires exact workspace package names in exclude".into());
    }
    let selected: Vec<_> = names
        .into_iter()
        .filter(|name| !exclude.contains(name))
        .collect();
    if selected.is_empty() {
        return Err("No packages selected".into());
    }
    Ok(selected)
}

impl Check {
    fn add_format_failure_context(
        &self,
        operation: Operation,
        manifest: &Path,
        result: &mut Value,
    ) {
        if !matches!(operation, Operation::Fmt | Operation::FmtCheck)
            || result["status"] != "failed"
        {
            return;
        }
        let scope = match (self.workspace, self.packages.is_empty()) {
            (true, _) => "workspace",
            (false, true) => "default",
            (false, false) => "packages",
        };
        let packages: Vec<_> = self.packages.iter().take(16).collect();
        result["format_context"] = json!({
            "manifest_path": manifest,
            "scope": scope,
            "packages": packages,
            "package_count": self.packages.len(),
            "requested_toolchain": self.project.toolchain,
        });
        if let Some(style_edition) = &self.style_edition {
            result["format_context"]["style_edition"] = json!(style_edition);
        }
    }

    fn stage_options(&self, operation: Operation) -> Self {
        let mut options = self.clone();
        options.continue_on_failure = false;
        options.crap = false;
        options.deny_warnings &= operation == Operation::Clippy;
        if operation != Operation::Test {
            options.test_filter = None;
        }
        if operation == Operation::FmtCheck {
            options.exclude.clear();
            options.features.clear();
            options.all_features = false;
            options.no_default_features = false;
            options.all_targets = false;
            options.locked = false;
            options.offline = false;
            options.frozen = false;
            options.target = None;
            options.profile = None;
        }
        options
    }
    fn validate_options(&self, operation: Operation) -> Result<(), String> {
        self.verify_options(operation)?;
        self.test_options(operation)?;
        self.program_options(operation)?;
        self.run_target(operation)?;
        self.selection()?;
        Ok(())
    }
    fn verify_options(&self, operation: Operation) -> Result<(), String> {
        if self.crap && (operation != Operation::Verify || self.test_filter.is_some()) {
            return Err("crap requires cargo_verify with an unfiltered test suite".into());
        }
        if self.continue_on_failure && operation != Operation::Verify {
            return Err("continue_on_failure requires cargo_verify".into());
        }
        Ok(())
    }
    fn test_options(&self, operation: Operation) -> Result<(), String> {
        if let Some(filter) = &self.test_filter
            && (!matches!(
                operation,
                Operation::Test | Operation::Nextest | Operation::Bench | Operation::Verify
            ) || filter.is_empty()
                || filter.starts_with('-')
                || filter.contains('\0'))
        {
            return Err("Invalid test_filter for this operation".into());
        }
        Ok(())
    }
    fn program_options(&self, operation: Operation) -> Result<(), String> {
        if operation != Operation::Run
            && (!self.program_args.is_empty() || self.bin.is_some() || self.example.is_some())
        {
            return Err("program_args, bin and example require cargo_run".into());
        }
        if self.bin.is_some() && self.example.is_some() {
            return Err("Choose bin or example".into());
        }
        Ok(())
    }
    fn run_target(&self, operation: Operation) -> Result<(), String> {
        if operation == Operation::Run
            && (self.workspace || self.all_targets || self.packages.len() > 1)
        {
            return Err("run requires a single runnable target".into());
        }
        if self.deny_warnings && !matches!(operation, Operation::Clippy | Operation::Verify) {
            return Err("deny_warnings requires cargo_clippy".into());
        }
        Ok(())
    }
    fn selection(&self) -> Result<(), String> {
        if self.workspace && !self.packages.is_empty() {
            return Err("Choose workspace or packages".into());
        }
        if !self.workspace && !self.exclude.is_empty() {
            return Err("exclude requires workspace".into());
        }
        if self.all_features && (!self.features.is_empty() || self.no_default_features) {
            return Err("all_features conflicts with explicit feature selection".into());
        }
        Ok(())
    }
    fn push_flags(&self, operation: Operation, args: &mut Vec<String>) {
        for (enabled, flag) in [
            (
                self.workspace,
                if matches!(operation, Operation::Fmt | Operation::FmtCheck) {
                    "--all"
                } else {
                    "--workspace"
                },
            ),
            (self.all_features, "--all-features"),
            (self.no_default_features, "--no-default-features"),
            (self.all_targets, "--all-targets"),
            (self.locked, "--locked"),
            (self.offline, "--offline"),
            (self.frozen, "--frozen"),
        ] {
            if enabled {
                args.push(flag.into());
            }
        }
    }
    fn validate_value(flag: &str, value: &str) -> Result<(), String> {
        if value.trim().is_empty() || value.starts_with('-') || value.contains('\0') {
            return Err(format!("Invalid value for {flag}"));
        }
        Ok(())
    }
    fn push_values(&self, operation: Operation, args: &mut Vec<String>) -> Result<(), String> {
        for (flag, values) in [
            ("--package", self.packages.as_slice()),
            ("--exclude", self.exclude.as_slice()),
            ("--features", self.features.as_slice()),
            ("--target", self.target.as_slice()),
            (
                if operation == Operation::Nextest {
                    "--cargo-profile"
                } else {
                    "--profile"
                },
                self.profile.as_slice(),
            ),
            ("--bin", self.bin.as_slice()),
            ("--example", self.example.as_slice()),
        ] {
            for value in values {
                Self::validate_value(flag, value)?;
                args.push(format!("{flag}={value}"));
            }
        }
        Ok(())
    }
    fn validate_flags(operation: Operation, args: &[String]) -> Result<(), String> {
        let supported = match operation {
            Operation::Fmt | Operation::FmtCheck => Some(&["--all", "--check", "--package"][..]),
            Operation::Clean => Some(
                &[
                    "--package",
                    "--target",
                    "--profile",
                    "--locked",
                    "--offline",
                    "--frozen",
                ][..],
            ),
            _ => None,
        };
        if let Some(supported) = supported {
            for arg in &args[1..] {
                let flag = arg.split('=').next().unwrap();
                if !supported.contains(&flag) {
                    return Err(format!("{flag} is unsupported for {}", operation.name()));
                }
            }
        }
        Ok(())
    }
    fn append_runner_args(&self, operation: Operation, command: &mut Command) {
        if operation == Operation::Run {
            command.arg("--").args(&self.program_args);
        } else if operation == Operation::Clippy && self.deny_warnings {
            command.args(["--", "-D", "warnings"]);
        }
        if let Some(filter) = &self.test_filter {
            command.arg(filter);
        }
        self.append_format_args(command);
    }

    fn append_format_args(&self, command: &mut Command) {
        if let Some(edition) = self.style_edition {
            let edition = match edition {
                StyleEdition::Rust2015 => "2015",
                StyleEdition::Rust2018 => "2018",
                StyleEdition::Rust2021 => "2021",
                StyleEdition::Rust2024 => "2024",
            };
            command.args(["--", "--style-edition", edition]);
        }
    }

    pub(crate) fn args(&self, operation: Operation) -> Result<Vec<String>, String> {
        if self.style_edition.is_some()
            && !matches!(operation, Operation::Fmt | Operation::FmtCheck)
        {
            return Err("style_edition is only supported for fmt and fmt_check".into());
        }
        self.validate_options(operation)?;
        let mut args = operation.initial_args();
        self.push_flags(operation, &mut args);
        self.push_values(operation, &mut args)?;
        Self::validate_flags(operation, &args)?;
        Ok(args)
    }
}

#[derive(Clone)]
pub struct Roots(Vec<PathBuf>);

impl Roots {
    pub fn new(paths: Vec<PathBuf>) -> Result<Self, String> {
        let mut roots = vec![];
        for path in paths {
            match canonical(&path) {
                Ok(root) if root.is_dir() => roots.push(root),
                Ok(_) => return Err(format!("{}: Root must be a directory", path.display())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => eprintln!(
                    "Ignoring missing cargo-mcp root: {}. Remove stale roots from the client registration when no longer needed.",
                    path.display()
                ),
                Err(error) => return Err(error.to_string()),
            }
        }
        if roots.is_empty() {
            return Err(
                "No usable cargo-mcp roots: configure at least one existing directory with --root"
                    .into(),
            );
        }
        Ok(Self(roots))
    }

    pub(crate) fn with_checkout(&self, checkout: PathBuf) -> Self {
        let mut roots = self.clone();
        roots.0.push(checkout);
        roots
    }

    pub(crate) fn resolve(&self, path: &Path) -> Result<PathBuf, String> {
        let path = canonical(path).map_err(|error| error.to_string())?;
        if !self.0.iter().any(|root| path.starts_with(root)) {
            return Err(format!(
                "Path outside authorized roots: {}. If this path belongs to a trusted checkout, confirm with the user before adding that checkout as a --root. Reconnect cargo-mcp and retry with cargo_workspace.",
                path.display()
            ));
        }
        Ok(path)
    }

    pub(crate) fn prepare(&self, p: &mut Project) -> Result<(), String> {
        if !p.directory.is_absolute() {
            return Err("directory must be absolute".into());
        }
        p.directory = self.resolve(&p.directory)?;
        if !p.directory.is_dir() {
            return Err("Expected a directory".into());
        }
        p.validate_environment()?;
        Ok(())
    }

    pub(crate) fn manifest(&self, p: &Project) -> Result<PathBuf, String> {
        let path = match &p.manifest_path {
            Some(path) => p.directory.join(path),
            None => p
                .directory
                .ancestors()
                .take_while(|dir| self.0.iter().any(|root| dir.starts_with(root)))
                .map(|dir| dir.join("Cargo.toml"))
                .find(|path| path.is_file())
                .ok_or("No Cargo.toml under authorized roots")?,
        };
        let path = self.resolve(&path)?;
        if !path.is_file() || path.file_name() != Some("Cargo.toml".as_ref()) {
            return Err("Expected a Cargo.toml file".into());
        }
        Ok(path)
    }

    pub async fn versions(&self, mut p: Project) -> Result<Value, String> {
        self.prepare(&mut p)?;
        if p.manifest_path.is_some() {
            self.manifest(&p)?;
        }
        let mut versions = json!({});
        for name in ["cargo", "rustc"] {
            let out = p
                .command(name)
                .arg("--version")
                .output()
                .await
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).into_owned());
            }
            versions[name] = json!(String::from_utf8_lossy(&out.stdout).trim());
        }
        Ok(versions)
    }

    fn validate_members(&self, data: &Value) -> Result<(), String> {
        self.resolve(Path::new(
            data["workspace_root"]
                .as_str()
                .ok_or("Missing workspace root")?,
        ))?;
        for member in data["packages"].as_array().ok_or("Missing packages")? {
            self.resolve(Path::new(
                member["manifest_path"].as_str().ok_or("Missing manifest")?,
            ))?;
        }
        Ok(())
    }
    pub(crate) async fn inspect(&self, p: &Project, manifest: &Path) -> Result<Value, String> {
        let out = p
            .command("cargo")
            .args([
                "metadata",
                "--format-version=1",
                "--no-deps",
                "--manifest-path",
            ])
            .arg(manifest)
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        let data: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
        self.validate_members(&data)?;
        Ok(data)
    }

    pub async fn metadata(&self, mut p: Project, compact: bool) -> Result<Value, String> {
        self.prepare(&mut p)?;
        let data = self.inspect(&p, &self.manifest(&p)?).await?;
        if !compact {
            return Ok(data);
        }
        let members: Vec<_> = data["packages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pkg| json!({"name": pkg["name"], "manifest_path": pkg["manifest_path"]}))
            .collect();
        Ok(
            json!({"root": data["workspace_root"], "target_directory": data["target_directory"], "members": members}),
        )
    }

    pub fn validate(&self, check: &mut Check, operation: Operation) -> Result<(), String> {
        check.args(operation)?;
        self.prepare(&mut check.project)?;
        self.manifest(&check.project)?;
        Ok(())
    }

    pub async fn execute(
        &self,
        check: Check,
        directory: PathBuf,
        operation: Operation,
    ) -> Result<Value, String> {
        if operation == Operation::Verify {
            return self.verify(check, &directory).await;
        }
        self.execute_stage(check, directory, operation).await
    }

    fn clean_target(&self, metadata: &Value) -> Result<PathBuf, String> {
        let target = Path::new(
            metadata["target_directory"]
                .as_str()
                .ok_or("Missing target directory")?,
        );
        let workspace = self.resolve(Path::new(
            metadata["workspace_root"]
                .as_str()
                .ok_or("Missing workspace root")?,
        ))?;
        let expected = workspace.join("target");
        if target != expected || !self.is_disposable_target(target) {
            return Err("Refusing to clean outside a dedicated workspace target".into());
        }
        Ok(expected)
    }

    fn is_disposable_target(&self, target: &Path) -> bool {
        !target.is_symlink()
            && !["Cargo.toml", ".git"]
                .iter()
                .any(|marker| target.join(marker).exists())
            && !self.0.iter().any(|root| root.starts_with(target))
    }
    fn selection_reason(check: &Check) -> Option<&'static str> {
        if !check.packages.is_empty() || !check.exclude.is_empty() {
            return Some("package selection");
        }
        if !check.features.is_empty() || check.no_default_features || check.target.is_some() {
            return Some("feature or target selection");
        }
        None
    }

    fn skip_budget(
        check: &Check,
        root: &Path,
        baseline: &Path,
        data: &Value,
    ) -> Option<&'static str> {
        if data["workspace_root"].as_str().map(Path::new) != Some(root) {
            return Some("workspace outside analysis root");
        }
        if !Self::baseline_covers_workspace(baseline, root) {
            return Some("baseline does not declare this workspace");
        }
        if let Some(reason) = Self::selection_reason(check) {
            return Some(reason);
        }
        let Some(members) = data["packages"]
            .as_array()
            .filter(|items| !items.is_empty())
        else {
            return Some("unknown workspace members");
        };
        if !check.workspace && members.len() > 1 {
            return Some("use workspace=true for all members");
        }
        members
            .iter()
            .any(|member| {
                member["manifest_path"]
                    .as_str()
                    .is_none_or(|path| !Path::new(path).starts_with(root))
            })
            .then_some("member outside analysis root")
    }

    fn baseline_covers_workspace(baseline: &Path, root: &Path) -> bool {
        let Some(repository) = baseline
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
        else {
            return false;
        };
        let Ok(relative) = root.strip_prefix(repository) else {
            return false;
        };
        if relative.as_os_str().is_empty() {
            return baseline == root.join("tools/crap/baseline.json");
        }
        std::fs::read(baseline)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|config| config["rust_workspace"].as_str().map(PathBuf::from))
            .is_some_and(|scope| scope == relative)
    }

    async fn crap_metadata(check: &Check, manifest: &Path) -> Result<Value, String> {
        let mut command = check.project.command("cargo");
        command
            .args(["metadata", "--format-version=1", "--manifest-path"])
            .arg(manifest);
        command.args(
            check
                .args(Operation::Crap)?
                .into_iter()
                .skip(1)
                .filter(|arg| {
                    matches!(
                        arg.as_str(),
                        "--locked"
                            | "--offline"
                            | "--frozen"
                            | "--all-features"
                            | "--no-default-features"
                    ) || arg.starts_with("--features=")
                }),
        );
        if let Some(target) = &check.target {
            command.arg("--filter-platform").arg(target);
        }
        let error = |detail| format!("Could not resolve dependencies for CRAP coverage: {detail}");
        let out = command.output().await.map_err(|e| error(e.to_string()))?;
        if !out.status.success() {
            return Err(error(String::from_utf8_lossy(&out.stderr).into_owned()));
        }
        serde_json::from_slice(&out.stdout).map_err(|e| error(e.to_string()))
    }

    async fn measure_crap(
        &self,
        check: &Check,
        manifest: &Path,
        metadata: &Value,
        args: Vec<String>,
        directory: PathBuf,
    ) -> Result<Value, String> {
        let p = &check.project;
        let (root, baseline) = self.crap_project(manifest)?;
        let reason = baseline
            .as_deref()
            .and_then(|path| Self::skip_budget(check, root, path, metadata));
        let applied = baseline.clone().filter(|_| reason.is_none());
        let dependency_metadata = Self::crap_metadata(check, manifest).await?;
        let (packages, dependencies) =
            dependency_coverage(check, manifest, &args, &dependency_metadata);
        let mut coverage = p.coverage_command();
        coverage.args(args).arg("--manifest-path").arg(manifest);
        coverage.args(crap_coverage_args(&packages, check.all_targets));
        let mut result = crate::crap::measure(
            coverage,
            p.command("cargo"),
            root,
            directory,
            applied,
            dependencies,
        )
        .await
        .map_err(|e| e.to_string())?;
        Self::report_budget_scope(&mut result, baseline.as_deref(), reason);
        Self::report_local_path_coverage(&mut result, &packages);
        result["environment"] = json!({
            "os": std::env::consts::OS,
            "architecture": std::env::consts::ARCH,
            "requested_toolchain": p.toolchain,
            "versions": self.versions(p.clone()).await.ok(),
        });
        Ok(result)
    }
    fn report_local_path_coverage(result: &mut Value, packages: &[String]) {
        if !packages.is_empty() {
            result["local_path_coverage"] = json!({"packages": packages});
        }
    }
    fn report_budget_scope(result: &mut Value, baseline: Option<&Path>, reason: Option<&str>) {
        if let Some(path) = baseline {
            result["baseline_path"] = json!(path);
        }
        if let Some(reason) = reason
            && result["gate"].is_object()
        {
            result["gate"]["skipped_reason"] = json!(reason);
        }
    }

    fn crap_project<'a>(&self, manifest: &'a Path) -> Result<(&'a Path, Option<PathBuf>), String> {
        let root = manifest.parent().ok_or("Missing project directory")?;
        self.crap_baseline(root).map(|baseline| (root, baseline))
    }

    fn crap_baseline(&self, directory: &Path) -> Result<Option<PathBuf>, String> {
        for dir in directory.ancestors() {
            if !self.0.iter().any(|root| dir.starts_with(root)) {
                break;
            }
            let candidate = dir.join("tools/crap/baseline.json");
            if candidate.try_exists().map_err(|e| e.to_string())? {
                return self.resolve(&candidate).map(Some);
            }
            if dir.join(".git").try_exists().map_err(|e| e.to_string())? {
                break;
            }
        }
        Ok(None)
    }
    async fn execute_stage(
        &self,
        check: Check,
        directory: PathBuf,
        operation: Operation,
    ) -> Result<Value, String> {
        let args = check.args(operation)?;
        let p = &check.project;
        let manifest = self.manifest(p)?;
        operation.require_optional_tools()?;
        let metadata = self.inspect(p, &manifest).await?;
        if operation == Operation::Crap {
            return self
                .measure_crap(&check, &manifest, &metadata, args, directory)
                .await;
        }
        let mut command = p.stage_command(operation, args, &manifest, &directory)?;
        if operation == Operation::Clean {
            let resolved = self.clean_target(&metadata)?;
            command.arg("--target-dir").arg(resolved);
        }
        check.append_runner_args(operation, &mut command);
        let out = if operation == Operation::Coverage {
            crate::jobs::run_coverage(command).await
        } else {
            crate::jobs::run(command).await
        }
        .map_err(|e| e.to_string())?;
        let mut result = Self::stage_result(directory, operation, out).await?;
        check.add_format_failure_context(operation, &manifest, &mut result);
        Ok(result)
    }
    async fn stage_result(
        directory: PathBuf,
        operation: Operation,
        out: std::process::ExitStatus,
    ) -> Result<Value, String> {
        let mut result = tokio::task::spawn_blocking(move || {
            let mut result = crate::diagnostics::summarize(
                std::fs::File::open(directory.join("stdout"))?,
                std::fs::File::open(directory.join("stderr"))?,
                !out.success(),
            )?;
            if operation == Operation::Coverage && !out.success() {
                add_llvm_hint(&directory, &mut result);
            }
            crate::testing::summarize(operation, &directory, &mut result)?;
            Ok::<_, std::io::Error>(result)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;

        result["status"] = json!(if out.success() { "succeeded" } else { "failed" });
        result["exit_code"] = json!(out.code());

        result["logs_available"] = json!(true);
        Ok(result)
    }

    async fn verify_options(&self, check: &Check, operation: Operation) -> Result<Check, String> {
        let mut options = check.stage_options(operation);
        if operation == Operation::FmtCheck && !check.exclude.is_empty() {
            let data = self.metadata(check.project.clone(), false).await?;
            options.workspace = false;
            options.packages = selected_packages(&data, &check.exclude)?;
        }
        Ok(options)
    }

    async fn verify(&self, check: Check, directory: &Path) -> Result<Value, String> {
        let mut stages = Vec::new();
        let mut passed = true;
        for (stage, operation) in [
            ("fmt", Operation::FmtCheck),
            ("clippy", Operation::Clippy),
            (
                "test",
                if check.crap {
                    Operation::Crap
                } else {
                    Operation::Test
                },
            ),
        ] {
            if !passed && !check.continue_on_failure {
                stages.push(json!({"name":stage,"status":"skipped"}));
                continue;
            }
            let options = self.verify_options(&check, operation).await?;
            let path = directory.join(stage);
            std::fs::create_dir(&path).map_err(|e| e.to_string())?;
            let result = self
                .execute_stage(options, path, operation)
                .await
                .unwrap_or_else(|error| json!({"status":"failed","error":error}));
            passed &= result["status"] == "succeeded";
            let mut summary = stage_summary(stage, &result);
            summary["operation"] = json!(if operation == Operation::Crap {
                "coverage_and_crap"
            } else {
                stage
            });
            summary["log_stage"] = json!(stage);
            stages.push(summary);
        }
        Ok(json!({"status":if passed {"succeeded"} else {"failed"}, "stages":stages}))
    }
}

pub(crate) fn add_llvm_hint(directory: &Path, result: &mut Value) {
    use std::io::{Read, Seek, SeekFrom};

    let Ok(mut log) = std::fs::File::open(directory.join("stderr")) else {
        return;
    };
    let mut tail = [0; 8192];
    let length = log.metadata().map_or(0, |m| m.len());
    let offset = length.saturating_sub(tail.len() as u64);
    if log.seek(SeekFrom::Start(offset)).is_err() {
        return;
    }
    let Ok(size) = log.read(&mut tail) else {
        return;
    };
    let message = String::from_utf8_lossy(&tail[..size]);
    if message.contains("raw profile version mismatch") {
        result["error"] = json!(
            "LLVM profile version mismatch. Check rustc and llvm-profdata versions with the same toolchain. Ask before changing the server's LLVM configuration."
        );
    } else if message.contains("failed to find llvm-tools-preview") {
        result["error"] = json!(
            "LLVM tools unavailable for the active compiler. Retry with an installed rustup toolchain containing llvm-tools-preview. Ask before installing the component."
        );
    }
}

fn stage_summary(stage: &str, result: &Value) -> Value {
    let mut summary = json!({"name":stage,"status":result["status"]});
    for key in [
        "exit_code",
        "summary",
        "tests",
        "logs_available",
        "format_context",
        "error",
        "warnings",
        "max_warnings",
        "gate",
        "environment",
        "baseline_path",
        "local_path_coverage",
        "not_compiled",
        "top",
        "functions",
        "truncated",
        "report_path",
        "threshold",
        "stage",
    ] {
        if let Some(value) = result.get(key) {
            summary[key] = value.clone();
        }
    }
    summary
}
fn canonical(path: &Path) -> Result<PathBuf, std::io::Error> {
    path.canonicalize()
        .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

impl Project {
    fn stage_command(
        &self,
        operation: Operation,
        args: Vec<String>,
        manifest: &Path,
        directory: &Path,
    ) -> Result<Command, String> {
        let stdout = std::fs::File::create(directory.join("stdout")).map_err(|e| e.to_string())?;
        let stderr = std::fs::File::create(directory.join("stderr")).map_err(|e| e.to_string())?;
        let mut command = if operation == Operation::Coverage {
            self.coverage_command()
        } else {
            self.command("cargo")
        };
        command.env("CARGO_TERM_COLOR", "never");
        command
            .args(args)
            .arg("--manifest-path")
            .arg(manifest)
            .stdout(stdout)
            .stderr(stderr);
        Ok(command)
    }
    fn validate_environment(&self) -> Result<(), String> {
        if let Some(name) = &self.toolchain
            && (name.is_empty()
                || name.starts_with('-')
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)))
        {
            return Err("Invalid toolchain name".into());
        }
        for (key, value) in &self.env {
            if !ALLOWED_ENV.contains(&key.as_str()) || value.contains('\0') {
                return Err(format!("Unsupported environment setting: {key}"));
            }
        }
        Ok(())
    }

    fn coverage_command(&self) -> Command {
        let stale = ["LLVM_COV", "LLVM_PROFDATA"].iter().any(|key| {
            std::env::var_os(key)
                .is_some_and(|path| Path::new(&path).is_absolute() && !Path::new(&path).is_file())
        });
        if let Some(toolchain) = self
            .toolchain
            .as_deref()
            .or_else(|| (stale && on_path("rustup")).then_some("stable"))
        {
            let mut command = self.rustup_command(toolchain, "cargo");
            for key in [
                "CARGO",
                "RUSTC",
                "CARGO_BUILD_RUSTC",
                "LLVM_COV",
                "LLVM_PROFDATA",
            ] {
                command.env_remove(key);
            }
            return command;
        }
        self.command("cargo")
    }

    fn rustup_command(&self, toolchain: &str, name: &str) -> Command {
        let mut command = self.base_command("rustup");
        command.args(["run", toolchain, name]);
        command
    }

    pub(crate) fn command(&self, name: &str) -> Command {
        match &self.toolchain {
            Some(toolchain) => self.rustup_command(toolchain, name),
            None => self.base_command(name),
        }
    }

    fn base_command(&self, name: &str) -> Command {
        let mut cmd = Command::new(name);
        if let Some(path) = cargo_path() {
            cmd.env("PATH", path);
        }
        cmd.current_dir(&self.directory)
            .envs(&self.env)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        cmd
    }
}

#[cfg(test)]
#[path = "project_tests.rs"]
mod tests;
