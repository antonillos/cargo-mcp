use crate::{
    diagnostics::scan_lines,
    jobs,
    project::{Project, Roots},
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::File,
    io,
    num::NonZeroU32,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DependencyOperation {
    Add,
    Remove,
    Update,
    Tree,
    Outdated,
}

impl DependencyOperation {
    fn command(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Remove => "remove",
            Self::Update => "update",
            Self::Tree => "tree",
            Self::Outdated => "outdated",
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Dev,
    Build,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DependencyRequest {
    #[serde(flatten)]
    project: Project,
    #[serde(default)]
    pub(crate) background: bool,
    pub(crate) timeout_seconds: Option<NonZeroU32>,
    /// Crate specs for add, dependency names for remove, package specs for update.
    #[serde(default)]
    dependencies: Vec<String>,
    /// Workspace member for add, remove or tree.
    package: Option<String>,
    kind: Option<Kind>,
    /// Local crate directory for add. Relative paths resolve from the selected manifest.
    path: Option<PathBuf>,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default)]
    optional: bool,
    #[serde(default)]
    no_default_features: bool,
    #[serde(default)]
    locked: bool,
    #[serde(default)]
    offline: bool,
    #[serde(default)]
    dry_run: bool,
    precise: Option<String>,
    /// Tree depth, default 1.
    depth: Option<u32>,
    /// Reverse tree for this package spec.
    invert: Option<String>,
}

impl DependencyRequest {
    fn precise_option(
        &self,
        operation: DependencyOperation,
        args: &mut Vec<String>,
    ) -> Result<(), String> {
        if let Some(version) = &self.precise {
            if operation != DependencyOperation::Update || self.dependencies.len() != 1 {
                return Err("precise requires one dependency in update".into());
            }
            push_value(args, "--precise", version)?;
        }
        Ok(())
    }

    fn validate_add_options(&self, operation: DependencyOperation) -> Result<(), String> {
        let options = self.path.is_some()
            || !self.features.is_empty()
            || self.optional
            || self.no_default_features;
        if options && operation != DependencyOperation::Add {
            return Err("path and feature options require add".into());
        }
        if self.path.is_some() && self.dependencies.len() > 1 {
            return Err("A local path can name at most one dependency".into());
        }
        Ok(())
    }

    fn tree_options(
        &self,
        operation: DependencyOperation,
        args: &mut Vec<String>,
    ) -> Result<(), String> {
        if operation == DependencyOperation::Tree {
            args.push(format!("--depth={}", self.depth.unwrap_or(1)));
            if let Some(package) = &self.invert {
                push_value(args, "--invert", package)?;
            }
        } else if self.depth.is_some() || self.invert.is_some() {
            return Err("depth and invert require tree".into());
        }
        Ok(())
    }

    fn validate_specs(&self, operation: DependencyOperation) -> Result<(), String> {
        use DependencyOperation::*;
        match operation {
            Add if self.dependencies.is_empty() && self.path.is_none() => {
                return Err("Supply a dependency spec or local path".into());
            }
            Remove if self.dependencies.is_empty() => {
                return Err("Supply at least one dependency name".into());
            }
            Tree | Outdated if !self.dependencies.is_empty() => {
                return Err("dependencies is unsupported for this operation".into());
            }
            _ => {}
        }
        Ok(())
    }

    pub fn args(&self, operation: DependencyOperation) -> Result<Vec<String>, String> {
        let mut args = vec![operation.command().into()];
        self.selection(operation, &mut args)?;
        self.mode(operation, &mut args)?;
        self.resolution(operation, &mut args)?;
        Ok(args)
    }

    fn selection(
        &self,
        operation: DependencyOperation,
        args: &mut Vec<String>,
    ) -> Result<(), String> {
        use DependencyOperation::*;
        self.validate_specs(operation)?;
        if let Some(package) = &self.package {
            if !matches!(operation, Add | Remove | Tree) {
                return Err("package requires add, remove or tree".into());
            }
            push_value(args, "--package", package)?;
        }
        self.dependency_specs(operation, args)
    }

    fn dependency_specs(
        &self,
        operation: DependencyOperation,
        args: &mut Vec<String>,
    ) -> Result<(), String> {
        for item in &self.dependencies {
            if operation == DependencyOperation::Update {
                push_value(args, "--package", item)?;
            } else {
                validate_value(item)?;
            }
        }
        Ok(())
    }

    fn mode(&self, operation: DependencyOperation, args: &mut Vec<String>) -> Result<(), String> {
        use DependencyOperation::*;
        if let Some(kind) = &self.kind {
            if !matches!(operation, Add | Remove) {
                return Err("kind requires add or remove".into());
            }
            args.push(
                match kind {
                    Kind::Dev => "--dev",
                    Kind::Build => "--build",
                }
                .into(),
            );
        }
        self.add_options(operation, args)?;
        self.tree_options(operation, args)?;
        if operation == Outdated {
            args.push("--root-deps-only".into());
        }
        Ok(())
    }

    fn add_options(
        &self,
        operation: DependencyOperation,
        args: &mut Vec<String>,
    ) -> Result<(), String> {
        self.validate_add_options(operation)?;
        for feature in &self.features {
            push_value(args, "--features", feature)?;
        }
        push_flags(
            args,
            [
                (self.optional, "--optional"),
                (self.no_default_features, "--no-default-features"),
            ],
        );
        Ok(())
    }

    fn resolution(
        &self,
        operation: DependencyOperation,
        args: &mut Vec<String>,
    ) -> Result<(), String> {
        use DependencyOperation::*;
        if self.dry_run && !matches!(operation, Add | Remove | Update) {
            return Err("dry_run requires add, remove or update".into());
        }
        if operation == Outdated && (self.locked || self.offline) {
            return Err("locked and offline are unsupported by cargo-outdated".into());
        }
        self.precise_option(operation, args)?;
        push_flags(
            args,
            [
                (self.locked, "--locked"),
                (self.offline, "--offline"),
                (self.dry_run, "--dry-run"),
            ],
        );
        Ok(())
    }

    pub fn validate_paths(&mut self, roots: &Roots) -> Result<(), String> {
        roots.prepare(&mut self.project)?;
        let manifest = roots.manifest(&self.project)?;
        self.local_dependency(roots, &manifest)?;
        Ok(())
    }

    fn local_dependency(&self, roots: &Roots, manifest: &Path) -> Result<Option<PathBuf>, String> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        let parent = manifest.parent().ok_or("Missing manifest directory")?;
        let path = roots.resolve(&parent.join(path))?;
        roots.resolve(&path.join("Cargo.toml"))?;
        Ok(Some(path))
    }

    pub async fn execute(
        mut self,
        roots: Roots,
        operation: DependencyOperation,
        directory: PathBuf,
    ) -> Result<Value, String> {
        roots.prepare(&mut self.project)?;
        let manifest = roots.manifest(&self.project)?;
        let args = self.available_args(operation)?;
        roots.inspect(&self.project, &manifest).await?;
        let command = self.command(&roots, operation, args, &manifest)?;
        run(command, &directory)
            .await
            .map_err(|error| error.to_string())
    }

    fn available_args(&self, operation: DependencyOperation) -> Result<Vec<String>, String> {
        if operation == DependencyOperation::Outdated {
            crate::project::require_optional("cargo-outdated")?;
        }
        self.args(operation)
    }

    fn command(
        &self,
        roots: &Roots,
        operation: DependencyOperation,
        args: Vec<String>,
        manifest: &Path,
    ) -> Result<tokio::process::Command, String> {
        use DependencyOperation::*;
        let mut command = self.project.command("cargo");
        command
            .args(args)
            .arg("--manifest-path")
            .arg(manifest)
            .env("CARGO_TERM_COLOR", "never");
        if let Some(path) = self.local_dependency(roots, manifest)? {
            command.arg("--path").arg(path);
        }
        if matches!(operation, Add | Remove) && !self.dependencies.is_empty() {
            command.arg("--").args(&self.dependencies);
        }
        Ok(command)
    }
}

fn validate_value(value: &str) -> Result<(), String> {
    if value.trim().is_empty() || value.starts_with(['-', '+']) || value.contains('\0') {
        return Err("Invalid dependency option value".into());
    }
    Ok(())
}

fn push_value(args: &mut Vec<String>, flag: &str, value: &str) -> Result<(), String> {
    validate_value(value)?;
    args.push(format!("{flag}={value}"));
    Ok(())
}

fn push_flags(args: &mut Vec<String>, flags: impl IntoIterator<Item = (bool, &'static str)>) {
    args.extend(
        flags
            .into_iter()
            .filter(|(enabled, _)| *enabled)
            .map(|(_, flag)| flag.into()),
    );
}

async fn run(mut command: tokio::process::Command, directory: &Path) -> io::Result<Value> {
    let stdout = directory.join("stdout");
    let stderr = directory.join("stderr");
    command
        .stdout(File::create(&stdout)?)
        .stderr(File::create(&stderr)?);
    let status = jobs::run(command).await?;
    tokio::task::spawn_blocking(move || {
        let mut result = preview(&stdout)?;
        result["status"] = json!(if status.success() {
            "succeeded"
        } else {
            "failed"
        });
        result["exit_code"] = json!(status.code());
        result["stderr"] = preview(&stderr)?;
        Ok(result)
    })
    .await?
}

fn preview(path: &Path) -> io::Result<Value> {
    let mut lines = Vec::new();
    let mut count = 0;
    let mut clipped = false;
    let skipped = scan_lines(File::open(path)?, 8192, |line| {
        count += 1;
        if lines.len() < 8 {
            let text = String::from_utf8_lossy(line);
            let text = text.trim_end();
            let end = text.floor_char_boundary(240);
            clipped |= end < text.len();
            lines.push(text[..end].to_owned());
        }
    })?;
    Ok(json!({"lines":lines,"truncated":skipped||clipped||count>lines.len()}))
}

#[cfg(test)]
#[path = "dependencies_tests.rs"]
mod tests;
