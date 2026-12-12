---
name: cargo-mcp
description: Use the cargo-mcp server to develop, test, verify, and maintain Rust projects with compact reports and paginated Cargo logs.
---

# Cargo development with MCP

- Use the tools from the `cargo-mcp` server. Pass the absolute path to the intended checkout or worktree as `directory` on each project call. Use `manifest_path` for a specific member manifest. Keep every call within the configured roots.
- Use `cargo_workspace` when you need member names. Use `cargo_metadata` when you need manifest, target, or dependency declaration details. Check `cargo_capabilities` once per session when selecting optional tooling.
- Use `cargo_check` for a quick compile check and `cargo_test` with `test_filter` for focused feedback. Use `cargo_verify` for format check, Clippy, and tests in one job. Pass `locked: true` for CI parity when the project tracks Cargo.lock, and `deny_warnings: true` when required by project policy.
- If the project uses CRAP and the coverage tools are available, use `cargo_verify` with `crap: true` and an unfiltered test suite to run coverage and CRAP in the same verification job. For a standalone measurement, use `cargo_crap`. Apply the project's CRAP baseline without raising its limit to clear a failure.
- Use `cargo_fmt`, `cargo_add`, `cargo_remove`, `cargo_update`, and `cargo_clean` when the task authorizes their changes. Name the affected package or dependency when possible. Use dry run on supported dependency operations when assessing changes.
- Use `background: true` for long jobs when there is other work to do. Retain the returned `execution_id`, query `cargo_status` when needed, and use `cargo_cancel` when the job is no longer needed. Reuse an existing job result before starting the same work again.
- Read status, counts, and compact findings first. Fetch `cargo_logs` only for missing evidence. Read the relevant stream and, for `cargo_verify`, the affected `stage` (`fmt`, `clippy`, or `test`). Start at byte offset 0 and follow `next_offset` only while more context is needed.
- Treat a failed scan or an incomplete report as inconclusive. Use `cargo_audit` for RustSec findings and `cargo_deny` for policy checks. Distinguish findings, warnings, and execution errors in your report.
- When an operation reports a missing executable, check whether it is already installed outside the client's PATH. If it is missing, ask whether the user wants to install the specific executable, and give the reported install command. If the user declines, use an appropriate available check and identify any skipped validation. For Nextest, offer `cargo_test` as the standard runner.
- Follow project rules for the final checks. If an optional tool is missing, use an appropriate available check and identify any coverage or security validation that remains pending.

## Git worktrees

- Pass the absolute path of the new worktree as `directory`. If a registered root covers it, reuse the existing server.
- If the worktree is outside the registered roots, inspect the current client registration. When authorized to update it, run the installed binary with `cargo-mcp agent install <codex|opencode> --name <existing-alias>`. Pass one `--root` for each existing root and add `--root <absolute-worktree-path>`. Reuse the installed binary.
- Reload the client and verify both the new worktree and the original checkout with `cargo_workspace`. If registration cannot be updated, report the rejected directory and follow the project's Cargo fallback rules.
