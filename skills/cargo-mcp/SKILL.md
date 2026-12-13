---
name: cargo-mcp
description: Use the cargo-mcp server to develop, test, verify, and maintain Rust projects with compact reports and paginated Cargo logs.
---

# Cargo development with MCP

- Use the tools from the `cargo-mcp` server. Pass the absolute path to the intended checkout or worktree as `directory` on each project call. Use `manifest_path` for a specific member manifest. Keep every call within the configured roots.
- Use `cargo_workspace` when you need member names. Use `cargo_metadata` when you need manifest, target, or dependency declaration details. Check `cargo_capabilities` once per session when selecting optional tooling.
- Use `cargo_check` for a quick compile check and `cargo_test` with `test_filter` for focused feedback. Use `cargo_verify` for format check, Clippy, and tests in one job. Pass `locked: true` for CI parity when the project tracks Cargo.lock, and `deny_warnings: true` when required by project policy.
- If the project uses CRAP and the coverage tools are available, use `cargo_verify` with `crap: true` and an unfiltered test suite to run coverage and CRAP in the same verification job. For a standalone measurement, use `cargo_crap`. Apply the project's CRAP baseline without raising its limit to clear a failure. Compare the reported OS, architecture, toolchain and installed optional tools with CI before claiming parity. If they differ, report the local result as platform-specific and identify the remaining CI verification.
- Use `cargo_fmt`, `cargo_add`, `cargo_remove`, `cargo_update`, and `cargo_clean` when the task authorizes their changes. Name the affected package or dependency when possible. Use dry run on supported dependency operations when assessing changes.
- Prefer foreground operations when the client can wait. For background jobs, call `cargo_status` with the `execution_id` and `wait_seconds` (1–30). In Code Mode, make at most one status call per execution per block. Return the snapshot and end the block if the job is still active. While a job is active, `cargo_status` returns at most one snapshot per second per execution. Concurrent queries may wait longer. Terminal results bypass the limit. `cargo_jobs` reports per-job status counters. Use `cargo_cancel` when the job is no longer needed. Reuse an existing job result before starting the same work again.
- Read status, counts, and compact findings first. Fetch `cargo_logs` only for missing evidence. Read the relevant stream and, for `cargo_verify`, the affected `stage` (`fmt`, `clippy`, or `test`). Start at byte offset 0 and follow `next_offset` only while more context is needed. For `cargo_verify`, use each stage's `log_stage` to retrieve its logs and `operation` to identify coverage and CRAP. A CRAP `gate.passed` value of null means no baseline was applied. If `gate.skipped_reason` is present, report the reason and warnings. Never claim the budget passed based on a successful measurement or `baseline_path` alone.
- Treat a failed scan or an incomplete report as inconclusive. Use `cargo_audit` for RustSec findings and `cargo_deny` for policy checks. Distinguish findings, warnings, and execution errors in your report.
- When an operation reports a missing executable, check whether it is already installed outside the client's PATH. If it is missing, ask whether the user wants to install the specific executable, and give the reported install command. If the user declines, use an appropriate available check and identify any skipped validation. For Nextest, offer `cargo_test` as the standard runner.
- If coverage fails because `llvm-tools-preview` is unavailable, check the selected Rust toolchain. When an installed rustup toolchain already has the component, retry with that explicit `toolchain`. If coverage remains blocked and fixing it requires installing a component or changing configuration, ask the user a direct question with the exact proposed change before proceeding. Keep this decision separate from the final test report.
- Follow project rules for the final checks. If an optional tool is missing, use an appropriate available check and identify any coverage or security validation that remains pending.

## Connect or recover the MCP session

1. Check the active tool catalog for `cargo_capabilities` and `cargo_workspace`. If they are absent or project calls lack `directory`, inspect the selected client's exact Cargo MCP entry. Use `codex mcp get <alias>` in Codex or inspect the matching MCP entry in the OpenCode configuration. Read the registered command, alias, and all `--root` arguments. Avoid recursive searches and probing guessed roots.
2. Run `--version` on the registered executable to identify the binary on disk. Check `~/.local/libexec/cargo-mcp/cargo-mcp` if the entry is missing or points to an old binary. If the new binary is missing, use `./install.sh` from the trusted `antonillos/cargo-mcp` checkout. When authorized to register or update it, use the new binary with `agent install <codex|opencode> --name <alias> --root <absolute-checkout>`. The current installer preserves existing roots and client settings. For older installers, pass every existing root as well.
3. If the entry already points to the new binary and covers the worktree, refresh the MCP connection or start a fresh client session. When the current session cannot reload its tools, tell the user exactly which client session to reopen and what to verify. Skip standalone JSON-RPC probes for client integration checks.
4. In the refreshed session, call `cargo_capabilities` and then `cargo_workspace` with the actual crate directory. A missing path error leaves root coverage unknown. If the worktree is outside the configured roots, follow the procedure below.

For a Rust workspace below the repository root, declare its repository-relative directory as `rust_workspace` in `tools/crap/baseline.json`. For example, use `"rust_workspace": "rust/dispatcher"`. Select the workspace manifest and include every member when checking that budget.

## Diagnose a rejected checkout

- Cargo MCP can request one-call trust through an MCP form. Respect a declined or cancelled request. If the client cannot present an MCP form, use the client's interactive question tool when available (`request_user_input` in Codex). Include the exact checkout path and offer three choices: register only this checkout as a persistent `--root`, use the permitted Cargo CLI fallback for this operation, or cancel. Ask in chat if the interactive tool is unavailable. Wait for the user's choice before acting.

- When a project call returns `-32602` with `Path outside authorized roots`, use the reported path to diagnose the rejection. In Codex, run `codex mcp get <alias>` and check its `--root` arguments. `cargo_capabilities` lists tools, and `cargo_workspace` verifies access for a specific checkout.
- For sibling checkouts such as `/absolute/path/to/cargo-mcp` and `/absolute/path/to/ghbrief`, test each path with `cargo_workspace`. If only the first is authorized, ask whether to add the second checkout as its own root. After confirmation, use the existing alias and append `--root /absolute/path/to/ghbrief` using the installer procedure below. Reconnect and verify both paths.
- If the filesystem tool cannot read the installed skill, use `skills/cargo-mcp/SKILL.md` from an authorized checkout of the cargo-mcp repository.

## Preview OpenCode root changes

Use `cargo_agent_plan` with the absolute checkout as `directory` and the existing alias as `name` (default `cargo-mcp`). If the server cannot start, run `cargo-mcp agent plan opencode --name <alias> --root <absolute-checkout>`. Both preview the argument addition only. Review reported roots with the user before changing registration. A missing path may be temporary. Never remove it automatically. An empty diff means the configured roots already cover the checkout.

For an existing OpenCode registration, present the proposed addition and each requested removal. After approval, call `cargo_agent_apply` with the same `directory`, `name`, and returned `plan_id`. Include only explicitly approved paths marked `missing` in `remove_missing`. Respect a declined or cancelled form. If forms are unavailable or the server cannot start, use `cargo-mcp agent apply opencode --name <alias> --root <absolute-checkout> --plan-id <reviewed-id>` after approval, appending `--remove-missing <path>` for each approved removal. Review a new plan after a conflict. Check remaining issues before reconnecting and verifying both checkouts.

## Git worktrees

- Pass the absolute path of the new worktree as `directory`. If a registered root covers it, reuse the existing server.
- If the worktree is outside the registered roots, inspect the current client registration. For an existing OpenCode alias, follow the preview and apply procedure above. For other authorized registrations, run the installed binary with `cargo-mcp agent install <codex|opencode> --name <existing-alias>`. Append `--root <absolute-worktree-path>` to the command. Verify that the previous roots are still registered. Reuse the installed binary.
- Reload the client and verify both the new worktree and the original checkout with `cargo_workspace`. If registration cannot be updated, report the rejected directory and follow the project's Cargo fallback rules.
