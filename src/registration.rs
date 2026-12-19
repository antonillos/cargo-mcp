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
        return Err(
            "OpenCode JSONC already exists. Use --print and merge the fragment manually.".into(),
        );
    }
    Ok(dir.join("opencode.json"))
}

pub(super) fn fragment(
    client: Client,
    name: &str,
    exe: &Path,
    roots: &[PathBuf],
) -> Result<String> {
    let executable = exe.to_str().ok_or("Expected UTF-8 executable path")?;
    let mut args = Vec::new();
    for root in roots {
        args.push("--root");
        args.push(root.to_str().ok_or("Expected UTF-8 root path")?);
    }

    match client {
        Client::Codex => {
            let mut doc = toml_edit::DocumentMut::new();
            let server = &mut doc["mcp_servers"][name];
            server["command"] = toml_edit::value(executable);
            server["args"] = toml_edit::value(args.into_iter().collect::<toml_edit::Array>());
            Ok(doc.to_string())
        }
        Client::Opencode => {
            args.insert(0, executable);
            let config = serde_json::json!({
                "mcp": { "servers": { (name): { "type": "local", "command": args } } }
            });
            Ok(format!("{}\n", serde_json::to_string_pretty(&config)?))
        }
    }
}

pub(super) fn create_config(path: &Path, fragment: &str) -> Result<()> {
    use std::io::Write;

    let dir = path.parent().ok_or("Invalid config directory")?;
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(fragment.as_bytes())?;
    match temp.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
            "Configuration already exists at {}. Use --print and merge the fragment manually.",
            path.display()
        )
        .into()),
        Err(error) => Err(error.into()),
    }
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

fn registration_snapshot(name: &str) -> Result<(PathBuf, String)> {
    let dir = opencode_config_directory()?;
    let json = read_registration(&dir.join("opencode.json"), name)?;
    let jsonc = read_registration(&dir.join("opencode.jsonc"), name)?;
    match (json, jsonc) {
        (Some(_), Some(_)) => Err("OpenCode alias is defined in both JSON and JSONC".into()),
        (Some(snapshot), None) | (None, Some(snapshot)) => Ok(snapshot),
        (None, None) => Err("OpenCode V2 alias not found under mcp.servers".into()),
    }
}

fn read_registration(path: &Path, name: &str) -> Result<Option<(PathBuf, String)>> {
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    find_entry(&jsonc::mask(&source)?, name)?
        .map(|_| Ok((path.canonicalize()?, source)))
        .transpose()
}

pub(super) fn plan(name: &str, directory: &Path) -> Result<serde_json::Value> {
    let (path, source) = registration_snapshot(name)?;
    preview(&path, &source, name, directory)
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

fn validate_decision(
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
    let (path, source) = registration_snapshot(name)?;
    let report = preview(&path, &source, name, &request.plan.directory)?;
    validate_decision(request, &report)?;
    let command = registered_command(&jsonc::mask(&source)?, name)?;
    let updated = update_roots(&command, request, &report)?;
    Ok(serde_json::json!({
        "status": if command == updated { "unchanged" } else { "manual_update_required" },
        "path": path,
        "name": name,
        "directory": report["directory"],
        "previous_command": command,
        "command": updated,
        "removed": request.remove_missing
    }))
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

fn registered_command(source: &str, name: &str) -> Result<Vec<String>> {
    let entry = find_entry(source, name)?.ok_or("OpenCode V2 alias not found under mcp.servers")?;
    let server: Object = serde_json::from_str(entry.get())?;
    let raw = server
        .get("command")
        .ok_or("Expected local OpenCode command")?;
    serde_json::from_str(raw.get()).map_err(|_| "Expected a local OpenCode command array".into())
}

fn opencode_roots(source: &str, name: &str) -> Result<Vec<PathBuf>> {
    let command = registered_command(&jsonc::mask(source)?, name)?;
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
type Object<'a> = BTreeMap<String, &'a RawValue>;

fn find_entry<'a>(source: &'a str, name: &str) -> Result<Option<&'a RawValue>> {
    #[derive(Default, serde::Deserialize)]
    struct Mcp<'a> {
        #[serde(default, borrow)]
        servers: Object<'a>,
    }
    #[derive(serde::Deserialize)]
    struct Config<'a> {
        #[serde(default, borrow)]
        mcp: Mcp<'a>,
    }
    let config: Config = serde_json::from_str(source)?;
    Ok(config.mcp.servers.get(name).copied())
}
