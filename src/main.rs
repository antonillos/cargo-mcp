mod agent;
mod crap;
mod dependencies;
mod diagnostics;
mod jobs;
mod project;
mod security;
mod testing;

use clap::Parser;
use project::{Check, Operation, Project, Roots};
use rmcp::{
    ErrorData, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("CARGO_MCP_BUILD_DATE"), ")"),
    subcommand_negates_reqs = true,
    args_conflicts_with_subcommands = true
)]
struct Cli {
    /// Trusted project root. Repeat for additional roots.
    #[arg(long, required = true)]
    root: Vec<PathBuf>,
    /// Check target/crap/report.json against the project budget and exit.
    #[arg(long)]
    check_crap: bool,
    #[arg(long, requires = "check_crap")]
    base_baseline: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<agent::Command>,
}

#[derive(Clone)]
struct Server {
    roots: Roots,
    jobs: std::sync::Arc<jobs::Registry>,
    tool_router: ToolRouter<Self>,
}

type Reply = Result<CallToolResult, ErrorData>;

fn reply(result: Result<Value, String>) -> Reply {
    result
        .map(CallToolResult::structured)
        .map_err(|message| ErrorData::invalid_params(message, None))
}

fn check_schema(name: &str) -> serde_json::Map<String, Value> {
    let mut schema = rmcp::schemars::schema_for!(Check).to_value();
    schema["properties"]
        .as_object_mut()
        .unwrap()
        .retain(|key, field| {
            field.as_object_mut().unwrap().remove("default");
            match key.as_str() {
                "directory" | "manifest_path" | "toolchain" | "env" | "background"
                | "timeout_seconds" | "packages" => true,
                "workspace" => !matches!(name, "clean" | "run"),
                "program_args" | "bin" | "example" => name == "run",
                "deny_warnings" => matches!(name, "clippy" | "verify"),
                "test_filter" => matches!(name, "test" | "nextest" | "bench" | "verify"),
                "continue_on_failure" | "crap" => name == "verify",
                _ if matches!(name, "fmt" | "fmt_check") => false,
                "target" | "profile" | "locked" | "offline" | "frozen" => true,
                "exclude" | "all_targets" => !matches!(name, "clean" | "run"),
                _ => name != "clean",
            }
        });
    let mut map = schema.as_object().unwrap().clone();
    map.remove("$schema");
    map.remove("title");
    map
}

#[tool_router]
impl Server {
    #[tool(description = "List supported operations and optional executables on PATH")]
    async fn cargo_capabilities(&self) -> Reply {
        let mut optional = json!({});
        for name in [
            "cargo-nextest",
            "cargo-llvm-cov",
            "cargo-crap",
            "cargo-outdated",
            "cargo-audit",
            "cargo-deny",
            "cargo-clippy",
            "rustfmt",
        ] {
            optional[name] = json!(project::on_path(name));
        }
        reply(Ok(json!({
            "operations": ["capabilities", "toolchain", "metadata", "workspace", "check", "build", "clean", "run", "fmt", "fmt_check", "clippy", "test", "nextest", "bench", "coverage", "crap", "verify", "add", "remove", "update", "tree", "outdated", "audit", "deny", "logs", "jobs", "status", "cancel"],
            "optional_on_path": optional,
            "allowed_env": project::ALLOWED_ENV
        })))
    }

    #[tool(description = "Report Cargo and rustc versions for the specified directory")]
    async fn cargo_toolchain(&self, Parameters(p): Parameters<Project>) -> Reply {
        reply(self.roots.versions(p).await)
    }

    #[tool(description = "Return Cargo metadata v1 without external dependencies")]
    async fn cargo_metadata(&self, Parameters(p): Parameters<Project>) -> Reply {
        reply(self.roots.metadata(p, false).await)
    }

    #[tool(description = "List workspace root, members, manifests and target directory")]
    async fn cargo_workspace(&self, Parameters(p): Parameters<Project>) -> Reply {
        reply(self.roots.metadata(p, true).await)
    }

    #[tool(input_schema = check_schema("check"), description = "Check a trusted Rust project and return compact compiler diagnostics")]
    async fn cargo_check(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Check)
                .await,
        )
    }

    #[tool(input_schema = check_schema("build"), description = "Compile a project with compact diagnostics")]
    async fn cargo_build(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Build)
                .await,
        )
    }

    #[tool(input_schema = check_schema("clean"), description = "Remove Cargo build artifacts under an authorized root")]
    async fn cargo_clean(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Clean)
                .await,
        )
    }

    #[tool(input_schema = check_schema("run"), description = "Run a binary or example. Read program output with cargo_logs")]
    async fn cargo_run(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Run)
                .await,
        )
    }

    #[tool(input_schema = check_schema("fmt"), description = "Format Rust source files")]
    async fn cargo_fmt(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Fmt)
                .await,
        )
    }

    #[tool(input_schema = check_schema("fmt_check"), description = "Check Rust formatting")]
    async fn cargo_fmt_check(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::FmtCheck)
                .await,
        )
    }

    #[tool(input_schema = check_schema("clippy"), description = "Lint a Rust project with compact diagnostics")]
    async fn cargo_clippy(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Clippy)
                .await,
        )
    }

    #[tool(input_schema = check_schema("test"), description = "Run Cargo tests with counts and compact diagnostics")]
    async fn cargo_test(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Test)
                .await,
        )
    }

    #[tool(input_schema = check_schema("nextest"), description = "Run tests with the optional cargo-nextest runner")]
    async fn cargo_nextest(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Nextest)
                .await,
        )
    }

    #[tool(input_schema = check_schema("bench"), description = "Run Cargo benchmarks and keep benchmark output in logs")]
    async fn cargo_bench(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Bench)
                .await,
        )
    }

    #[tool(input_schema = check_schema("coverage"), description = "Run tests and summarize coverage using cargo-llvm-cov")]
    async fn cargo_coverage(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Coverage)
                .await,
        )
    }

    #[tool(input_schema = check_schema("verify"), 
        description = "Check format, Clippy and tests. Set crap=true for coverage and CRAP in the same test run"
    )]
    async fn cargo_verify(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Verify)
                .await,
        )
    }

    #[tool(input_schema = check_schema("crap"), 
        description = "Measure function CRAP with LLVM coverage. Report scores above 8 and enforce tools/crap/baseline.json when present"
    )]
    async fn cargo_crap(&self, Parameters(p): Parameters<Check>) -> Reply {
        reply(
            self.jobs
                .submit(self.roots.clone(), p, Operation::Crap)
                .await,
        )
    }

    #[tool(description = "Add a registry or local dependency")]
    async fn cargo_add(
        &self,
        Parameters(request): Parameters<dependencies::DependencyRequest>,
    ) -> Reply {
        self.dependency_job(request, dependencies::DependencyOperation::Add)
            .await
    }

    #[tool(description = "Remove dependencies from a Cargo manifest")]
    async fn cargo_remove(
        &self,
        Parameters(request): Parameters<dependencies::DependencyRequest>,
    ) -> Reply {
        self.dependency_job(request, dependencies::DependencyOperation::Remove)
            .await
    }

    #[tool(description = "Update Cargo.lock, optionally for selected packages")]
    async fn cargo_update(
        &self,
        Parameters(request): Parameters<dependencies::DependencyRequest>,
    ) -> Reply {
        self.dependency_job(request, dependencies::DependencyOperation::Update)
            .await
    }

    #[tool(description = "Show a bounded Cargo dependency tree")]
    async fn cargo_tree(
        &self,
        Parameters(request): Parameters<dependencies::DependencyRequest>,
    ) -> Reply {
        self.dependency_job(request, dependencies::DependencyOperation::Tree)
            .await
    }

    #[tool(description = "Show direct dependency updates using optional cargo-outdated")]
    async fn cargo_outdated(
        &self,
        Parameters(request): Parameters<dependencies::DependencyRequest>,
    ) -> Reply {
        self.dependency_job(request, dependencies::DependencyOperation::Outdated)
            .await
    }

    #[tool(description = "Audit the workspace Cargo.lock for RustSec advisories")]
    async fn cargo_audit(&self, Parameters(request): Parameters<security::Request>) -> Reply {
        self.security_job(request, security::Tool::Audit).await
    }

    #[tool(
        description = "Check dependency policies with cargo-deny using the locked dependency graph"
    )]
    async fn cargo_deny(&self, Parameters(request): Parameters<security::Request>) -> Reply {
        self.security_job(request, security::Tool::Deny).await
    }

    #[tool(description = "List recent session jobs, newest first")]
    async fn cargo_jobs(&self) -> Reply {
        reply(Ok(self.jobs.list()))
    }

    #[tool(description = "Get current status or final result by execution ID")]
    async fn cargo_status(&self, Parameters(request): Parameters<jobs::Request>) -> Reply {
        reply(self.jobs.lookup(&request.execution_id, false).await)
    }

    #[tool(description = "Cancel a queued or running job and return its final state")]
    async fn cargo_cancel(&self, Parameters(request): Parameters<jobs::Request>) -> Reply {
        reply(self.jobs.lookup(&request.execution_id, true).await)
    }

    #[tool(description = "Read a page of stdout or stderr for a check in this server session")]
    async fn cargo_logs(&self, Parameters(request): Parameters<diagnostics::LogRequest>) -> Reply {
        let logs = self.jobs.clone();
        reply(
            tokio::task::spawn_blocking(move || diagnostics::log_page(logs.logs.path(), request))
                .await
                .map_err(|e| ErrorData::internal_error(e.to_string(), None))?
                .map_err(|e| e.to_string()),
        )
    }
}

impl Server {
    async fn security_job(&self, request: security::Request, tool: security::Tool) -> Reply {
        let roots = self.roots.clone();
        reply(
            self.jobs
                .enqueue(
                    request.background,
                    request.timeout_seconds,
                    move |directory| request.execute(roots, tool, directory),
                )
                .await,
        )
    }

    async fn dependency_job(
        &self,
        request: dependencies::DependencyRequest,
        operation: dependencies::DependencyOperation,
    ) -> Reply {
        request
            .args(operation)
            .map_err(|error| ErrorData::invalid_params(error, None))?;
        let roots = self.roots.clone();
        reply(
            self.jobs
                .enqueue(
                    request.background,
                    request.timeout_seconds,
                    move |directory| request.execute(roots, operation, directory),
                )
                .await,
        )
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        info.server_info.name = env!("CARGO_PKG_NAME").into();
        info.server_info.version = env!("CARGO_PKG_VERSION").into();
        info
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    if let Some(command) = cli.command {
        return command.run();
    }
    if cli.check_crap {
        crap::enforce(&cli.root[0], cli.base_baseline.as_deref())?;
        return Ok(());
    }
    serve(cli.root).await
}

async fn serve(root: Vec<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let jobs = std::sync::Arc::new(jobs::Registry::new()?);
    let server = Server {
        roots: Roots::new(root)?,
        jobs: jobs.clone(),
        tool_router: Server::tool_router(),
    };
    server
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    jobs.shutdown().await;
    Ok(())
}
