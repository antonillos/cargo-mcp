use clap::{Args, Subcommand, ValueEnum};
use std::path::PathBuf;

#[path = "registration.rs"]
mod registration;

use rmcp::schemars::{self, JsonSchema};

#[derive(clap::Args, serde::Deserialize, JsonSchema)]
#[group(skip)]
pub struct Plan {
    /// Absolute checkout to propose as an OpenCode root.
    #[arg(long = "root")]
    pub directory: PathBuf,
    /// Existing OpenCode alias (defaults to cargo-mcp).
    #[arg(long)]
    pub name: Option<String>,
}

impl Plan {
    pub fn preview(&self) -> Result<serde_json::Value, String> {
        let name = self.name.as_deref().unwrap_or("cargo-mcp");
        validate_name(name)?;
        registration::plan(name, &self.directory).map_err(|error| error.to_string())
    }
}

#[derive(clap::Args, serde::Deserialize, JsonSchema)]
#[group(skip)]
pub struct Apply {
    #[command(flatten)]
    #[serde(flatten)]
    pub plan: Plan,
    /// Identifier from the reviewed cargo_agent_plan response.
    #[arg(long)]
    pub plan_id: String,
    /// Exact missing roots approved for removal. Omit to keep all roots.
    #[arg(long)]
    #[serde(default)]
    pub remove_missing: Vec<PathBuf>,
}

impl Apply {
    pub fn apply(&self) -> Result<serde_json::Value, String> {
        registration::apply(self).map_err(|error| error.to_string())
    }
}

#[derive(Subcommand)]
pub enum Command {
    /// Manage client registration and the agent skill.
    Agent {
        #[command(subcommand)]
        action: Action,
    },
    /// Run the same verification gate as the MCP server and print JSON.
    Verify(Verify),
}

#[derive(Args)]
pub struct Verify {
    /// Absolute path of the trusted project directory.
    #[arg(long)]
    directory: PathBuf,
    #[arg(long)]
    locked: bool,
    #[arg(long)]
    all_targets: bool,
    #[arg(long)]
    deny_warnings: bool,
    /// Run tests under LLVM coverage and apply the project's CRAP budget.
    #[arg(long)]
    crap: bool,
    #[arg(long)]
    test_filter: Option<String>,
}

impl Verify {
    fn roots(&self) -> Result<crate::project::Roots, String> {
        if !self.directory.is_absolute() {
            return Err("--directory must be an absolute path".into());
        }
        crate::project::Roots::new(vec![self.directory.clone()])
    }

    async fn execute(self) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        let roots = self.roots()?;
        let check = serde_json::from_value(serde_json::json!({
            "directory": self.directory,
            "locked": self.locked,
            "all_targets": self.all_targets,
            "deny_warnings": self.deny_warnings,
            "crap": self.crap,
            "test_filter": self.test_filter,
        }))?;
        let jobs = crate::jobs::Registry::new()?;
        Ok(jobs
            .submit(roots, check, crate::project::Operation::Verify)
            .await?)
    }
}

fn report_verification(value: serde_json::Value) -> Result<(), Box<dyn std::error::Error>> {
    let succeeded = value["status"] == "succeeded";
    let error = value["stages"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|stage| stage["error"].as_str())
        .or_else(|| value["error"].as_str());
    let failure = (!succeeded).then(|| {
        error
            .unwrap_or("Verification failed; see the JSON result on stdout")
            .to_owned()
    });
    print_result(value)?;
    match failure {
        Some(message) => Err(message.into()),
        None => Ok(()),
    }
}

#[derive(Subcommand)]
pub enum Action {
    /// Preview changes to an existing registration without writing files.
    Plan {
        #[arg(value_parser = ["opencode"])]
        client: String,
        #[command(flatten)]
        request: Plan,
    },
    /// Show the manual command change for a reviewed OpenCode V2 plan.
    Apply {
        #[arg(value_parser = ["opencode"])]
        client: String,
        #[command(flatten)]
        request: Apply,
    },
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
        /// Print a configuration fragment without installing anything.
        #[arg(long, conflicts_with = "force")]
        print: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Client {
    Codex,
    Opencode,
}

impl Command {
    pub async fn run(self) -> Result<(), Box<dyn std::error::Error>> {
        match self {
            Self::Agent { action } => Self::run_agent(action),
            Self::Verify(verify) => report_verification(verify.execute().await?),
        }
    }

    fn run_agent(action: Action) -> Result<(), Box<dyn std::error::Error>> {
        match action {
            Action::Plan { request, .. } => print_result(request.preview()?),
            Action::Apply { request, .. } => print_result(request.apply()?),
            Action::Install {
                client,
                root,
                name,
                force,
                print,
            } => Self::install(client, root, name, force, print),
        }
    }

    fn install(
        client: Client,
        root: Vec<PathBuf>,
        name: String,
        force: bool,
        print: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        validate_name(&name)?;
        let roots = canonical_roots(root)?;
        let executable = std::env::current_exe()?.canonicalize()?;
        let fragment = registration::fragment(client, &name, &executable, &roots)?;
        if print {
            print!("{fragment}");
            return Ok(());
        }
        register_client(client, &name, &fragment, force)
    }
}

fn register_client(
    client: Client,
    name: &str,
    fragment: &str,
    force: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let skill = skill_destination(client)?;
    let path = registration::config_path(client)?;
    registration::create_config(&path, fragment)?;
    println!("Registered {name} in {}", path.display());
    install_skill(&skill, force)?;
    println!("Skill available at {}", skill.display());
    Ok(())
}

fn print_result(value: serde_json::Value) -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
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
