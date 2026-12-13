use super::{Client, home_directory, opencode_config_directory};
use serde_json::value::RawValue;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) fn config_path(client: Client) -> Result<PathBuf> {
    match client {
        Client::Codex => {
            let home = codex_home()?;
            Ok(home.join("config.toml"))
        }
        Client::Opencode => opencode_path(),
    }
}
fn codex_home() -> Result<PathBuf> {
    Ok(
        match std::env::var_os("CODEX_HOME").filter(|p| !p.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => home_directory()?.join(".codex"),
        },
    )
}
fn opencode_path() -> Result<PathBuf> {
    let dir = opencode_config_directory()?;
    if dir.join("opencode.jsonc").try_exists()? {
        return Err("Cannot safely merge OpenCode JSONC. Update the registration manually.".into());
    }
    Ok(dir.join("opencode.json"))
}

pub(super) fn update(
    path: &Path,
    client: Client,
    name: &str,
    exe: &Path,
    roots: &[PathBuf],
) -> Result<bool> {
    if !path.try_exists()? {
        return Ok(false);
    }
    let path = path.canonicalize()?;
    let original = fs::read_to_string(&path)?;
    let updated = render(client, &original, name, exe, roots)?;
    let Some(updated) = updated else {
        return Ok(false);
    };
    replace_config(&path, &original, &updated)?;
    println!("Registered {name} in {}", path.display());
    Ok(true)
}
fn render(
    client: Client,
    original: &str,
    name: &str,
    exe: &Path,
    roots: &[PathBuf],
) -> Result<Option<String>> {
    let executable = exe.to_str().ok_or("Expected UTF-8 executable path")?;
    match client {
        Client::Codex => codex(original, name, executable, roots),
        Client::Opencode => opencode(original, name, executable, roots),
    }
}
fn replace_config(path: &Path, original: &str, updated: &str) -> Result<()> {
    if updated != original {
        let temp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        fs::write(temp.path(), updated)?;
        if fs::read_to_string(path)? != original {
            return Err("Client configuration changed during registration. Retry.".into());
        }
        temp.persist(path)?;
    }
    Ok(())
}

fn merge(command: &str, args: &mut Vec<String>, roots: &[PathBuf]) -> Result<()> {
    validate_command(command)?;
    let mut existing = existing_roots(args)?;
    for root in roots {
        if !existing.contains(root) {
            args.push("--root".into());
            args.push(root.to_str().ok_or("Expected UTF-8 root")?.into());
            existing.push(root.clone());
        }
    }
    Ok(())
}

fn validate_command(command: &str) -> Result<()> {
    let expected = format!("cargo-mcp{}", std::env::consts::EXE_SUFFIX);
    if Path::new(command).file_name().and_then(|n| n.to_str()) != Some(expected.as_str()) {
        return Err("Alias belongs to another command. Choose a different --name.".into());
    }
    Ok(())
}

#[path = "jsonc.rs"]
mod jsonc;

fn planning_path(name: &str) -> Result<PathBuf> {
    let dir = opencode_config_directory()?;
    let mut selected = None;
    for file in ["opencode.json", "opencode.jsonc"] {
        let path = dir.join(file);
        if has_alias(&path, name)? && selected.replace(path).is_some() {
            return Err("OpenCode alias is defined in both JSON and JSONC".into());
        }
    }
    selected.ok_or_else(|| "OpenCode alias not found".into())
}

fn has_alias(path: &Path, name: &str) -> Result<bool> {
    if !path.try_exists()? {
        return Ok(false);
    }
    let source = fs::read_to_string(path)?;
    Ok(find_entry(&jsonc::mask(&source)?, name)?.is_some())
}

pub(super) fn plan(name: &str, directory: &Path) -> Result<serde_json::Value> {
    let path = planning_path(name)?.canonicalize()?;
    preview(&path, &fs::read_to_string(&path)?, name, directory)
}

fn preview(path: &Path, source: &str, name: &str, directory: &Path) -> Result<serde_json::Value> {
    if !directory.is_absolute() {
        return Err("Expected an absolute checkout directory".into());
    }
    let roots = opencode_roots(source, name)?;
    let target = directory.canonicalize()?;
    if !target.is_dir() {
        return Err("Checkout must be a directory".into());
    }
    let mut report = root_plan(name, &target, roots);
    let snapshot = serde_json::to_vec(&(path, source, &report))?;
    report["plan_id"] = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, &snapshot)
        .to_string()
        .into();
    Ok(report)
}

pub(super) fn validate_decision(
    request: &super::Apply,
    report: &serde_json::Value,
) -> std::result::Result<(), String> {
    if report["plan_id"] != request.plan_id {
        return Err("OpenCode configuration or root status changed. Review a new plan.".into());
    }
    let issues = report["issues"].as_array().ok_or("Missing plan issues")?;
    for root in &request.remove_missing {
        let missing = issues
            .iter()
            .any(|issue| issue["reason"] == "missing" && issue["root"].as_str() == root.to_str());
        if !missing {
            return Err("Only missing roots listed in the reviewed plan may be removed".into());
        }
    }
    Ok(())
}

pub(super) fn apply(request: &super::Apply) -> Result<serde_json::Value> {
    let name = request.plan.name.as_deref().unwrap_or("cargo-mcp");
    super::validate_name(name)?;
    let path = planning_path(name)?.canonicalize()?;
    let _lock = super::registration_lock(&path)?;
    let original = fs::read_to_string(&path)?;
    apply_snapshot(request, name, &path, &original)
}

fn apply_snapshot(
    request: &super::Apply,
    name: &str,
    path: &Path,
    original: &str,
) -> Result<serde_json::Value> {
    let report = preview(path, original, name, &request.plan.directory)?;
    validate_decision(request, &report)?;
    let updated = apply_command(original, name, request, &report)?;
    replace_config(path, original, &updated)?;
    let changed = original != updated;
    Ok(serde_json::json!({
        "status": if changed { "applied" } else { "unchanged" },
        "reconnect_required": changed, "directory": report["directory"],
        "removed": request.remove_missing
    }))
}

fn apply_command(
    source: &str,
    name: &str,
    request: &super::Apply,
    report: &serde_json::Value,
) -> Result<String> {
    let masked = jsonc::mask(source)?;
    let (raw, command) = registered_command(&masked, name)?;
    let updated = update_roots(&command, request, report)?;
    if updated == command {
        return Ok(source.into());
    }
    let start = raw.as_ptr() as usize - masked.as_ptr() as usize;
    let original = &source[start..start + raw.len()];
    let comments = jsonc::comments(original)?;
    let replacement = serde_json::to_string(&updated)?;
    let replacement = format!("[{}{}", comments, &replacement[1..]);
    Ok(replace_array(source, original, replacement))
}

fn update_roots(
    command: &[String],
    request: &super::Apply,
    report: &serde_json::Value,
) -> Result<Vec<String>> {
    let mut updated = vec![command[0].clone()];
    for pair in command[1..].as_chunks::<2>().0 {
        if !request
            .remove_missing
            .iter()
            .any(|root| root.to_str() == Some(&pair[1]))
        {
            updated.extend_from_slice(pair);
        }
    }
    if report["covered"] == false {
        updated.push("--root".into());
        updated.push(
            report["directory"]
                .as_str()
                .ok_or("Invalid checkout")?
                .into(),
        );
    }
    Ok(updated)
}

fn registered_command<'a>(source: &'a str, name: &str) -> Result<(&'a str, Vec<String>)> {
    let entry = find_entry(source, name)
        .map_err(|_| "Invalid or ambiguous OpenCode configuration")?
        .ok_or("OpenCode alias not found")?;
    let raw = command_array(entry)?;
    let command =
        serde_json::from_str(raw).map_err(|_| "Expected a local OpenCode command array")?;
    Ok((raw, command))
}

fn opencode_roots(source: &str, name: &str) -> Result<Vec<PathBuf>> {
    let (_, command) = registered_command(&jsonc::mask(source)?, name)?;
    let (exe, args) = command.split_first().ok_or("Missing OpenCode executable")?;
    validate_command(exe)?;
    existing_roots(args)
}

fn root_plan(name: &str, target: &Path, roots: Vec<PathBuf>) -> serde_json::Value {
    use serde_json::json;
    let mut covered = false;
    let mut issues = Vec::new();
    for root in roots {
        let reason = match root.canonicalize() {
            Ok(path) if path.is_dir() => {
                covered |= target.starts_with(path);
                continue;
            }
            Ok(_) => "not_directory",
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => "missing",
            Err(_) => "inaccessible",
        };
        issues.push(json!({"root": root, "reason": reason}));
    }
    let diff = if covered {
        String::new()
    } else {
        format!("+ \"--root\", {}", json!(target))
    };
    json!({
        "name": name, "directory": target, "covered": covered,
        "status": if !issues.is_empty() { "review_required" } else if covered { "covered" } else { "add_root" },
        "issue_count": issues.len(), "issues": &issues[..issues.len().min(20)], "diff": diff
    })
}

fn existing_roots(args: &[String]) -> Result<Vec<PathBuf>> {
    let mut existing = Vec::new();
    for pair in args.chunks(2) {
        if pair.len() != 2 || pair[0] != "--root" || !Path::new(&pair[1]).is_absolute() {
            return Err("Cannot safely extend custom arguments. Choose another --name.".into());
        }
        existing.push(PathBuf::from(&pair[1]));
    }
    Ok(existing)
}
fn codex(source: &str, name: &str, exe: &str, roots: &[PathBuf]) -> Result<Option<String>> {
    let mut doc = source.parse::<toml_edit::DocumentMut>()?;
    let Some(server) = doc.get_mut("mcp_servers").and_then(|m| m.get_mut(name)) else {
        return Ok(None);
    };
    update_codex(server, exe, roots)?;
    Ok(Some(doc.to_string()))
}
fn update_codex(server: &mut toml_edit::Item, exe: &str, roots: &[PathBuf]) -> Result<()> {
    let command = server
        .get("command")
        .and_then(|v| v.as_str())
        .ok_or("Expected local Codex command")?;
    let array = server
        .get("args")
        .and_then(|a| a.as_array())
        .ok_or("Expected Codex arguments")?;
    let mut args = codex_args(array)?;
    merge(command, &mut args, roots)?;
    let count = array.len();
    if command != exe {
        server["command"] = toml_edit::value(exe);
    }
    let array = server["args"].as_array_mut().ok_or("Invalid arguments")?;
    for arg in &args[count..] {
        array.push(arg.as_str());
    }
    Ok(())
}
fn codex_args(array: &toml_edit::Array) -> Result<Vec<String>> {
    Ok(array
        .iter()
        .map(|v| {
            v.as_str()
                .map(String::from)
                .ok_or("Expected string argument")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?)
}

type Object<'a> = BTreeMap<String, &'a RawValue>;

fn opencode(source: &str, name: &str, exe: &str, roots: &[PathBuf]) -> Result<Option<String>> {
    let Some(entry) = find_entry(source, name)? else {
        return Ok(None);
    };
    let raw = command_array(entry)?;
    let command = updated_command(raw, exe, roots)?;
    Ok(Some(replace_array(source, raw, command)))
}
fn find_entry<'a>(source: &'a str, name: &str) -> Result<Option<&'a RawValue>> {
    #[derive(serde::Deserialize)]
    struct Config<'a> {
        #[serde(default, borrow)]
        mcp: Object<'a>,
    }
    let Config { mcp: entries } = serde_json::from_str(source)?;
    let nested = nested_servers(&entries)?;
    let entry = match (entries.get(name), nested.get(name)) {
        (None, None) => return Ok(None),
        (Some(entry), None) | (None, Some(entry)) => entry,
        _ => return Err("Ambiguous OpenCode registration".into()),
    };
    Ok(Some(entry))
}
fn nested_servers<'a>(entries: &Object<'a>) -> Result<Object<'a>> {
    match entries.get("servers") {
        Some(servers) => Ok(serde_json::from_str(servers.get())?),
        None => Ok(Object::new()),
    }
}

fn command_array(entry: &RawValue) -> Result<&str> {
    let server: Object = serde_json::from_str(entry.get())?;
    let raw = server
        .get("command")
        .ok_or("Expected local OpenCode command")?
        .get();
    Ok(raw)
}
fn updated_command(raw: &str, exe: &str, roots: &[PathBuf]) -> Result<String> {
    let mut command: Vec<String> = serde_json::from_str(raw)?;
    let mut args = command.split_off(command.len().min(1));
    let previous = command.first().ok_or("Missing OpenCode executable")?;
    let count = args.len();
    merge(previous, &mut args, roots)?;
    if previous == exe && count == args.len() {
        return Ok(raw.into());
    }
    args.insert(0, exe.into());
    Ok(serde_json::to_string(&args)?)
}
fn replace_array(source: &str, raw: &str, command: String) -> String {
    // RawValue borrows the command array directly from the original JSON.
    let start = raw.as_ptr() as usize - source.as_ptr() as usize;
    let mut updated = source.to_owned();
    updated.replace_range(start..start + raw.len(), &command);
    updated
}
