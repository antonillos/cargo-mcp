use clap::{Subcommand, ValueEnum};
use std::path::PathBuf;

#[path = "registration.rs"]
mod registration;

#[derive(Subcommand)]
pub enum Command {
    /// Manage client registration and the agent skill.
    Agent {
        #[command(subcommand)]
        action: Action,
    },
}

#[derive(Subcommand)]
pub enum Action {
    /// Register the running executable and install its skill globally.
    Install {
        #[arg(value_enum)]
        client: Client,
        /// Trusted project directory. Repeat for additional roots.
        #[arg(long, required = true)]
        root: Vec<PathBuf>,
        /// Registration name in the selected client.
        #[arg(long, default_value = "cargo-mcp")]
        name: String,
        /// Back up and replace a differing installed skill.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Client {
    Codex,
    Opencode,
}

impl Command {
    pub fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        let Self::Agent {
            action:
                Action::Install {
                    client,
                    root,
                    name,
                    force,
                },
        } = self;
        validate_name(&name)?;
        let roots = canonical_roots(root)?;
        let executable = std::env::current_exe()?.canonicalize()?;
        let skill = skill_destination(client)?;
        register(client, &name, executable, roots)?;
        install_skill(&skill, force)?;
        println!("Skill available at {}", skill.display());
        Ok(())
    }
}

fn validate_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() || name.starts_with('-') {
        return Err("Invalid MCP registration name");
    }
    Ok(())
}

fn canonical_roots(roots: Vec<PathBuf>) -> Result<Vec<PathBuf>, Box<dyn std::error::Error>> {
    let roots = roots
        .into_iter()
        .map(std::fs::canonicalize)
        .collect::<Result<Vec<_>, _>>()?;
    crate::project::Roots::new(roots.clone())?;
    Ok(roots)
}

fn register(
    client: Client,
    name: &str,
    executable: PathBuf,
    roots: Vec<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let path = registration::config_path(client)?;
    let _lock = registration_lock(&path)?;
    if registration::update(&path, client, name, &executable, &roots)? {
        return Ok(());
    }
    add_server(client, name, executable, roots)
}

fn registration_lock(path: &std::path::Path) -> Result<std::fs::File, Box<dyn std::error::Error>> {
    let dir = path.parent().ok_or("Invalid config directory")?;
    std::fs::create_dir_all(dir)?;
    let lock = std::fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join(".cargo-mcp.lock"))?;
    lock.lock()?;
    Ok(lock)
}
fn add_server(
    client: Client,
    name: &str,
    executable: PathBuf,
    roots: Vec<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut command = match client {
        Client::Codex => std::process::Command::new("codex"),
        Client::Opencode => std::process::Command::new("opencode"),
    };
    command.args(["mcp", "add", name]);
    if matches!(client, Client::Opencode) {
        command.arg("--global");
    }
    command.arg("--").arg(executable);
    for root in roots {
        command.arg("--root").arg(root);
    }
    if !command.status()?.success() {
        return Err(std::io::Error::other("Client rejected the MCP registration").into());
    }
    Ok(())
}

fn install_skill(skill: &std::path::Path, force: bool) -> Result<(), Box<dyn std::error::Error>> {
    create_skill_directory(skill)?;
    write_skill(skill, force)
}

fn create_skill_directory(skill: &std::path::Path) -> std::io::Result<()> {
    let directory = skill
        .parent()
        .ok_or_else(|| std::io::Error::other("Missing skill directory"))?;
    std::fs::create_dir_all(directory)
}

fn write_skill(skill: &std::path::Path, force: bool) -> Result<(), Box<dyn std::error::Error>> {
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(skill)
    {
        Ok(mut file) => std::io::Write::write_all(&mut file, SKILL.as_bytes())?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            update_skill(skill, force)?
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn update_skill(skill: &std::path::Path, force: bool) -> Result<(), Box<dyn std::error::Error>> {
    let previous = std::fs::read(skill)?;
    if previous != SKILL.as_bytes() {
        replace_skill(skill, &previous, force)?;
    }
    Ok(())
}

fn replace_skill(
    skill: &std::path::Path,
    previous: &[u8],
    force: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if !force {
        return Err(
            "MCP registered, but the existing skill differs. Use --force to back up and replace it"
                .into(),
        );
    }
    let directory = skill.parent().ok_or("Missing skill directory")?;
    back_up_skill(directory, previous)?;
    let replacement = tempfile::NamedTempFile::new_in(directory)?;
    std::fs::write(replacement.path(), SKILL)?;
    replacement.persist(skill)?;
    Ok(())
}

fn back_up_skill(
    directory: &std::path::Path,
    previous: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let backup = tempfile::Builder::new()
        .prefix("SKILL.md.bak.")
        .tempfile_in(directory)?;
    std::fs::write(backup.path(), previous)?;
    let (_, path) = backup.keep()?;
    println!("Backed up skill: {}", path.display());
    Ok(())
}

const SKILL: &str = include_str!("../skills/cargo-mcp/SKILL.md");

fn skill_destination(client: Client) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let directory = match std::env::var_os("CARGO_MCP_SKILLS_DIR") {
        Some(path) => PathBuf::from(path),
        None => match client {
            Client::Codex => home_directory()?.join(".agents/skills"),
            Client::Opencode => opencode_config_directory()?.join("skills"),
        },
    };
    Ok(directory.join("cargo-mcp/SKILL.md"))
}

fn opencode_config_directory() -> Result<PathBuf, Box<dyn std::error::Error>> {
    match std::env::var_os("XDG_CONFIG_HOME").filter(|path| !path.is_empty()) {
        Some(path) => Ok(PathBuf::from(path).join("opencode")),
        None => Ok(home_directory()?.join(".config/opencode")),
    }
}

fn home_directory() -> Result<PathBuf, Box<dyn std::error::Error>> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| "Cannot find the home directory".into())
}
