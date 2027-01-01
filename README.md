<p align="center">
  <img src="logo.svg" width="144" height="144" alt="Terminal crab holding a command prompt">
</p>
<h1 align="center">cargo-mcp</h1>

`cargo_capabilities` includes `runtimeIdentity`: package version, build-time Git revision (null outside the exact checkout), SHA-256 fingerprint of the shipped skill, and capabilities version 1.

**Run Cargo checks from your AI coding agent and keep build logs out of the conversation until you need them.**

cargo-mcp is a local [Model Context Protocol](https://modelcontextprotocol.io/) server that connects agents such as Codex and OpenCode to Cargo over stdio.

[Install](#install-from-a-checkout) · [Connect a client](#connect-a-client) · [Browse tools](#tools)

## How it saves development time and AI tokens

- **Verify a change in one call.** `cargo_verify` checks formatting, runs Clippy, then runs tests. By default, a formatting failure skips both later stages.
- **Read less output.** The agent gets stage summaries and test counts. It can fetch one page of a failed stage’s output without sending the entire build log to the model.
- **Avoid repeat runs.** Reuse the execution ID to inspect a job or retrieve logs in the same server session. After a fix, use `cargo_test` with `test_filter` to rerun matching tests.

### Try it with your agent

> Verify this Rust workspace. If a stage fails, explain the first failure and fetch only the logs you need.

For a workspace with a committed `Cargo.lock`, the agent can call `cargo_verify` with these arguments.

```json
{
  "directory": "/absolute/path/to/rust-project",
  "locked": true
}
```

If Clippy fails and the summary needs more context, the agent can call `cargo_logs` with the returned execution ID.

```json
{
  "execution_id": "<execution_id>",
  "stage": "clippy",
  "stream": "stderr",
  "offset": 0
}
```

Follow `next_offset` only if the first page leaves a question unanswered. Token savings depend on how much output the agent would otherwise read.

## Install from a checkout

Install current stable Rust and Cargo. To build and install this checkout with Bash, run:

```sh
./install.sh
```

The installer rebuilds the release binary using Cargo.lock and installs it under `~/.local/libexec/cargo-mcp`. It updates the bundled skill under `~/.local/share/cargo-mcp/skills` and installs the active skill under `~/.agents/skills` (override with `SKILLS_DIR`). An identical active skill is left unchanged. If it differs, use `./install.sh --force` to save a backup and replace it. Set `PREFIX`, `BIN_DIR`, or `SHARE_DIR` to override the destinations. Run `./install.sh --no-build` to reuse a binary already in `target/release`. Re-run `./install.sh` after source changes and restart the MCP client to pick up the replacement binary.

The installer also exposes `cargo-mcp` through a link in `PREFIX/bin` (`~/.local/bin` by default). It preserves commands already present at that path. If your shell cannot find the new executable, add this line to your shell configuration (for example, `~/.zshrc` for Zsh), or run it in the current shell:

```sh
export PATH="$HOME/.local/bin:$PATH"
cargo-mcp --help
```

With a custom `PREFIX`, use its `bin` directory in `PATH`.

Cargo also supports installing the executable directly:

```sh
cargo install --path . --locked
cargo-mcp --help
```

`cargo-mcp --version` prints the package version and the UTC build date as `YYYY.MM.DD.HH.MM`. Use the absolute executable path in your MCP configuration. The manually triggered **Build distribution** workflow also produces binaries for Linux x86-64, macOS arm64, and Windows x86-64. The source checkout includes the agent skill and configuration templates.

Optional Cargo operations report the missing executable and how to make it
available to the MCP client. The agent should offer to install the specific
tool when needed, after checking whether it already exists outside the
client's `PATH`.

## Connect a client

Choose the absolute path to the executable and one or more trusted project roots. Repeat `--root` for additional roots, including any external directories containing Git worktrees. Every project tool takes an absolute `directory`; `manifest_path` optionally selects a specific Cargo.toml.

From the Rust project you want to authorize, run the command for your client. Each command registers the binary and installs the agent skill.

```sh
~/.local/libexec/cargo-mcp/cargo-mcp agent install codex --root "$PWD"
~/.local/libexec/cargo-mcp/cargo-mcp agent install opencode --root "$PWD"
```

Registration is global with the alias `cargo-mcp`. Use `--name` to choose another alias. Installation creates a new global configuration atomically and stops if the file already exists. Add `--print` to emit a standalone TOML fragment for Codex or a JSON fragment for OpenCode 2 without writing any files. Merge the server entry into your existing configuration and keep its existing roots and settings when updating it. For existing OpenCode registrations, you can also use the preview and apply workflow below.

When installation creates the configuration, it installs the skill under `~/.agents/skills` for Codex or `${XDG_CONFIG_HOME:-$HOME/.config}/opencode/skills` for OpenCode. Set `CARGO_MCP_SKILLS_DIR` to override the destination. Use `--force` to back up and replace a differing skill during installation.

- **Codex** — merge [the TOML example](examples/codex.toml) into your Codex config or run `codex mcp add cargo-mcp -- /absolute/path/to/cargo-mcp --root /absolute/path/to/rust-project`. Check the registration with `codex mcp list`. [Codex MCP documentation](https://learn.chatgpt.com/docs/extend/mcp?surface=cli)
- **OpenCode 2** — merge [the JSON example](examples/opencode.json) into your OpenCode configuration. Start a session and call `cargo_capabilities` to verify the integration. On OpenCode 2.4.4, `opencode mcp list --standalone` can return an empty list during startup. Check again from a running session with `/mcps`. [OpenCode MCP documentation](https://opencode.ai/docs/mcp-servers/)

Open a fresh agent session. Call `cargo_capabilities` to check the connection and available tools, then call `cargo_workspace` with the project’s absolute `directory` to confirm access.

### Diagnose an unauthorized checkout

Suppose `cargo-mcp` and `ghbrief` are sibling checkouts and only `cargo-mcp`
was registered. Call `cargo_workspace` with each absolute `directory`. The
authorized checkout returns its workspace. For an outside directory containing
Cargo.toml, clients supporting MCP form elicitation can ask whether to trust
the resolved directory and its descendants for this call. Accepting with
the trust box checked retries the operation once with that temporary root.
Later calls require fresh approval. Declining, cancelling, or leaving the box
unchecked returns JSON-RPC `-32602`. When the MCP form is unavailable, the
server returns `status: "authorization_required"` with the resolved checkout,
requested operation, and questions under `interactive_setup`. The client
agent should present those choices and wait for an answer. Project jobs
validate explicitly supplied paths outside the roots
before queueing, including in background mode. Failures after admission use
the job's structured `status`.

For OpenCode, call `cargo_agent_plan` with an absolute `directory` and optional
`name` (default `cargo-mcp`). The server ignores a root that no longer exists,
logs it to stderr, and starts with the remaining valid roots; any other root
error still aborts startup, and the server fails when no configured root is
usable. The preview is read-only: if the server cannot start, preview the same
plan from the installed binary. To prepare a stale root removal, validate the
reviewed plan with `cargo_agent_apply` or its CLI equivalent.

```sh
~/.local/libexec/cargo-mcp/cargo-mcp agent plan opencode --root "$PWD"
```

The preview looks for the existing alias under `mcp.servers` in the OpenCode V2
files `opencode.json` and `opencode.jsonc`. If both files define the alias,
resolve the duplicate before generating a plan. The preview shows the proposed
argument addition and reports up to 20 root issues and their total count.
Review missing or inaccessible roots before editing the registration.
Call the read-only `cargo_agent_apply` with the same `directory`, `name`, and
returned `plan_id` to validate the plan and prepare the manual change. Optionally
list exact paths marked `missing` in `remove_missing`. The CLI provides the same
result when the server cannot start.

```sh
~/.local/libexec/cargo-mcp/cargo-mcp agent apply opencode --root "$PWD" \
  --plan-id "$PLAN_ID" --remove-missing /absolute/path/to/removed-worktree
```

Omit `--remove-missing` to keep every existing root. Repeat it for each approved
removal. If the configuration or reviewed root status changes, preview again.
When the result reports `manual_update_required`, open the file in `path` and
replace only the `command` array under `mcp.servers.<name>` with the returned
`command`. If the file changed since validation, generate a fresh plan before
editing it. The status `unchanged` requires no edit. Resolve any remaining root
issues before restarting OpenCode, then verify the original and added checkouts
with `cargo_workspace`.

In Codex, `codex mcp get cargo-mcp` shows the registered `--root` arguments.
Ask the user whether to authorize just the missing trusted checkout before
changing the registration. To generate a fragment for both checkouts:

```sh
~/.local/libexec/cargo-mcp/cargo-mcp agent install codex --print \
  --root /absolute/path/to/cargo-mcp \
  --root /absolute/path/to/ghbrief
```

Merge the printed arguments into the existing server entry, keeping any other
roots and settings. Reconnect and call `cargo_workspace` again for each checkout.
The MCP server reports the rejection and leaves the client configuration to
the user or an agent with their approval. If the installed skill is outside
the client's filesystem tool roots, use the [repository copy](skills/cargo-mcp/SKILL.md).

Unix distribution artifacts contain a tar.gz archive to preserve executable permissions.

Install the [agent behavior skill](skills/cargo-mcp/SKILL.md) as `~/.agents/skills/cargo-mcp/SKILL.md` or `.agents/skills/cargo-mcp/SKILL.md` at the consuming project root. Both clients support these locations. [Codex skills documentation](https://learn.chatgpt.com/docs/build-skills) · [OpenCode skills documentation](https://opencode.ai/docs/skills/)

Only authorize trusted project roots. Build scripts, proc macros, tests, and executable targets run with the MCP server's OS permissions. The root checks constrain project selection.

## Tools

| Area | Tools |
| --- | --- |
| Project | `cargo_capabilities`, `cargo_toolchain`, `cargo_metadata`, `cargo_workspace` |
| Build and quality | `cargo_check`, `cargo_build`, `cargo_clean`, `cargo_run`, `cargo_fmt`, `cargo_fmt_check`, `cargo_clippy`, `cargo_verify` |
| Tests and coverage | `cargo_test`, `cargo_nextest`, `cargo_bench`, `cargo_coverage`, `cargo_crap` |
| Dependencies | `cargo_add`, `cargo_remove`, `cargo_update`, `cargo_tree`, `cargo_outdated` |
| Security | `cargo_audit`, `cargo_deny` |
| Jobs | `cargo_jobs`, `cargo_status`, `cargo_cancel`, `cargo_logs` |

For routine verification call `cargo_verify` with `directory`. Use `locked: true` for a checked-in lockfile, `deny_warnings: true` to make Clippy warnings fail, and `crap: true` to measure CRAP during the same instrumented test run. Verification stops after the first failed stage by default. Set `continue_on_failure: true` to run all stages.

Queries return compact reports. Long-running commands accept `background: true` and an optional `timeout_seconds`. Prefer foreground operations when the client can wait. For background jobs, call `cargo_status` with the `execution_id` and `wait_seconds` (1–30). In Code Mode, make at most one status call per execution per block. Return the snapshot and end the block if the job is still active. While a job is active, `cargo_status` returns at most one snapshot per second per execution. Concurrent queries may wait longer. Terminal results bypass the limit. `cargo_jobs` reports per-job status counters. Use `cargo_logs` for the relevant stream and follow `next_offset` as needed. For verification logs also pass the stage name `fmt`, `clippy`, or `test`. Logs and job history are scoped to one server session. Full descendant cancellation is implemented on Unix.

### CLI verification

Run the same verification pipeline as the MCP `cargo_verify` tool in CI without
starting an MCP server:

```sh
cargo-mcp verify --directory /absolute/path/to/project --locked --all-targets --deny-warnings --crap
```

The directory must be absolute and trusted. The flags shown are optional;
`--test-filter <FILTER>` selects tests and is incompatible with `--crap`.
Verification prints the same structured result as pretty JSON. It exits 0
only if all stages pass, including the CRAP budget and fail-closed coverage
checks when enabled. A verification failure exits 1. The CLI removes temporary
job logs when it exits, so retain stdout for the CI report.

## Optional tools

| Operation | Requirement |
| --- | --- |
| Formatting and linting | Rust toolchain components `rustfmt` and `clippy` |
| Nextest | `cargo-nextest` |
| Coverage | `cargo-llvm-cov` and `llvm-tools-preview` |
| CRAP | Coverage requirements plus `cargo-crap` |
| Outdated | `cargo-outdated` |
| Security | `cargo-audit` and `cargo-deny` |

Both `cargo_fmt` and `cargo_fmt_check` accept an optional `style_edition`
(`"2015"`, `"2018"`, `"2021"`, or `"2024"`). This overrides rustfmt's
style edition for the call. Omit it to use the project's defaults. Use the
same setting when applying and checking formatting.

Formatting failures include `format_context` with the resolved manifest,
selection scope, up to 16 selected package names, the total package count, and
the requested toolchain. The full formatting diff remains available through
`cargo_logs`. For `cargo_verify`, read the `fmt` stage.

CRAP automatically passes `--include-build-script` to include build scripts in
coverage. It fails closed when analyzed source files are missing from the
coverage report or when coverage files are not analyzed, even without a
baseline. Missing per-function coverage also fails, except when the file has
a coverage record and the function has no LCOV function record (for example,
`cfg(windows)` code on macOS). CRAP lists those locations in `compiled_out`.
When Cargo resolves local path dependencies outside the workspace, including
vendored `[patch.crates-io]` targets, CRAP disables the workspace-only rustc
wrapper to instrument them alongside workspace code and lists their package
names in `local_path_coverage.packages`. With `--target` in this mode,
coverage for proc macros and build scripts is unavailable. CRAP regenerates
the LCOV report with the local dependencies' compiled rlibs as extra objects,
without rerunning tests. This reports real zero coverage for instrumented
functions that were not linked into the test binaries. Source files absent
from the regenerated report are listed in `not_compiled` only for local packages
whose rlib was included. Other file mismatches still fail the measurement.
This requires cargo-llvm-cov 0.9.3 or later for `--object`. Older versions
that reject the flag, including the current CI pin of 0.9.2, retain the
original LCOV report and missing-file checks.

Install optional Cargo tools on the server's PATH. For this project's pinned CI versions and CRAP budget see [the verification workflow](.github/workflows/verify.yml) and [the baseline](tools/crap/baseline.json).

`cargo_clean` requires the workspace's own `target` directory. Dedicate this directory to build artifacts. `cargo_verify` accepts exact workspace member names in `exclude`.
