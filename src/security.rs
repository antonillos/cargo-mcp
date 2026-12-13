use crate::{
    jobs,
    project::{Project, Roots, require_optional},
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, BufReader},
    num::NonZeroU32,
    path::{Path, PathBuf},
};
use tokio::process::Command;

#[derive(Clone, Copy, PartialEq)]
pub enum Tool {
    Audit,
    Deny,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Policy {
    Advisories,
    Bans,
    Licenses,
    Sources,
}

impl Policy {
    fn name(&self) -> &'static str {
        match self {
            Self::Advisories => "advisories",
            Self::Bans => "bans",
            Self::Licenses => "licenses",
            Self::Sources => "sources",
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    #[serde(flatten)]
    project: Project,
    #[serde(default)]
    pub background: bool,
    pub timeout_seconds: Option<NonZeroU32>,
    /// Use the cached advisory database.
    #[serde(default)]
    no_fetch: bool,
    /// Optional subset of cargo-deny checks.
    #[serde(default)]
    checks: Vec<Policy>,
}

impl Request {
    pub fn validate_paths(&mut self, roots: &Roots) -> Result<PathBuf, String> {
        roots.prepare(&mut self.project)?;
        roots.manifest(&self.project)
    }

    pub async fn execute(
        mut self,
        roots: Roots,
        tool: Tool,
        directory: PathBuf,
    ) -> Result<Value, String> {
        let manifest = self.prepare(&roots, tool)?;
        let data = roots.inspect(&self.project, &manifest).await?;
        let root = workspace_root(&data)?;
        let command = self.command(&roots, tool, root, &manifest)?;
        launch(command, tool, directory)
            .await
            .map_err(|e| e.to_string())
    }

    fn prepare(&mut self, roots: &Roots, tool: Tool) -> Result<PathBuf, String> {
        let manifest = self.validate_paths(roots)?;
        require_optional(match tool {
            Tool::Audit => "cargo-audit",
            Tool::Deny => "cargo-deny",
        })?;
        Ok(manifest)
    }

    fn configure_audit(
        &self,
        command: &mut Command,
        roots: &Roots,
        root: &Path,
    ) -> Result<(), String> {
        if !self.checks.is_empty() {
            return Err("checks requires cargo_deny".into());
        }
        command
            .arg("audit")
            .arg("--json")
            .arg("--file")
            .arg(roots.resolve(&root.join("Cargo.lock"))?);
        if self.no_fetch {
            command.arg("--no-fetch");
        }
        Ok(())
    }
    fn command(
        &self,
        roots: &Roots,
        tool: Tool,
        root: &Path,
        manifest: &Path,
    ) -> Result<Command, String> {
        let mut command = self.project.command("cargo");
        match tool {
            Tool::Audit => self.configure_audit(&mut command, roots, root)?,
            Tool::Deny => {
                command
                    .args(["deny", "--format", "json", "--locked", "--manifest-path"])
                    .arg(manifest)
                    .arg("check");
                if self.no_fetch {
                    command.arg("--disable-fetch");
                }
                command.args(self.checks.iter().map(Policy::name));
            }
        }
        Ok(command)
    }
}

fn workspace_root(data: &Value) -> Result<&Path, String> {
    data["workspace_root"]
        .as_str()
        .map(Path::new)
        .ok_or_else(|| "Missing workspace root".into())
}

async fn launch(mut command: Command, tool: Tool, directory: PathBuf) -> io::Result<Value> {
    let stdout = directory.join("stdout");
    let stderr = directory.join("stderr");
    command
        .stdout(File::create(&stdout)?)
        .stderr(File::create(&stderr)?);
    let status = jobs::run(command).await?;
    tokio::task::spawn_blocking(move || {
        let report = match tool {
            Tool::Audit => audit(&stdout),
            Tool::Deny => deny(&stderr, &stdout),
        };
        let mut result = verdict(report, status.code());
        result["exit_code"] = json!(status.code());
        Ok(result)
    })
    .await?
}

fn verdict(report: io::Result<Value>, code: Option<i32>) -> Value {
    let Ok(mut report) = report else {
        return json!({"status":"failed","verdict":"execution_error","error":"Missing or invalid security report. Inspect cargo_logs."});
    };
    let errors = report["errors"].as_u64().unwrap_or_default();
    let warnings = report["warnings"].as_u64().unwrap_or_default();
    let (status, verdict) = match (code, errors, warnings) {
        (Some(0), 0, 0) => ("succeeded", "clean"),
        (Some(0), 0, _) => ("succeeded", "warnings"),
        (Some(_), 1.., _) => ("failed", "findings"),
        _ => ("failed", "execution_error"),
    };
    report["status"] = json!(status);
    report["verdict"] = json!(verdict);
    report
}

fn read_audit(path: &Path) -> io::Result<Value> {
    let file = File::open(path)?;
    if file.metadata()?.len() > 16 * 1024 * 1024 {
        return Err(invalid());
    }
    Ok(serde_json::from_reader(BufReader::new(file))?)
}

fn audit(path: &Path) -> io::Result<Value> {
    let data = read_audit(path)?;
    let list = data["vulnerabilities"]["list"]
        .as_array()
        .ok_or_else(invalid)?;
    if data["vulnerabilities"]["count"].as_u64() != Some(list.len() as u64) {
        return Err(invalid());
    }
    let warnings = data["warnings"].as_object().ok_or_else(invalid)?;
    let mut count = 0;
    let mut examples: Vec<_> = list.iter().take(5).map(advisory).collect();
    for group in warnings.values() {
        let items = group.as_array().ok_or_else(invalid)?;
        count += items.len();
        examples.extend(items.iter().take(5 - examples.len()).map(advisory));
    }
    Ok(
        json!({"errors":list.len(),"warnings":count,"findings":examples,"truncated":list.len()+count>5}),
    )
}

fn invalid() -> io::Error {
    io::Error::other("Incomplete security report")
}

fn advisory(item: &Value) -> Value {
    json!({"id":item["advisory"]["id"],"package":item["package"]["name"],
        "version":item["package"]["version"],"title":short(&item["advisory"]["title"])})
}

fn short(value: &Value) -> &str {
    let text = value.as_str().unwrap_or_default();
    &text[..text.floor_char_boundary(180)]
}

fn deny(stderr: &Path, stdout: &Path) -> io::Result<Value> {
    let mut examples = Vec::new();
    let mut summary = None;
    for path in [stderr, stdout] {
        crate::diagnostics::scan_lines(File::open(path)?, 256 * 1024, |line| {
            if let Ok(event) = serde_json::from_slice::<Value>(line) {
                collect_event(event, &mut examples, &mut summary);
            }
        })?;
    }
    deny_counts(summary.ok_or_else(invalid)?, examples)
}

fn collect_event(mut event: Value, examples: &mut Vec<Value>, summary: &mut Option<Value>) {
    let fields = event["fields"].take();
    match event["type"].as_str() {
        Some("summary") => *summary = Some(fields),
        Some("diagnostic") if examples.len() < 5 => examples.push(json!({
            "code":fields["code"],"severity":fields["severity"],"message":short(&fields["message"])
        })),
        _ => {}
    }
}

fn deny_counts(summary: Value, examples: Vec<Value>) -> io::Result<Value> {
    let checks = summary
        .as_object()
        .filter(|v| !v.is_empty())
        .ok_or_else(invalid)?;
    let mut errors = 0u64;
    let mut warnings = 0u64;
    for counts in checks.values() {
        errors = errors.saturating_add(counts["errors"].as_u64().ok_or_else(invalid)?);
        warnings = warnings.saturating_add(counts["warnings"].as_u64().ok_or_else(invalid)?);
    }
    Ok(
        json!({"errors":errors,"warnings":warnings,"findings":examples,"truncated":errors.saturating_add(warnings)>examples.len() as u64}),
    )
}

#[cfg(test)]
#[path = "security_tests.rs"]
mod tests;
