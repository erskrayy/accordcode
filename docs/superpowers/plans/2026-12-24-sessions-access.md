# Sessions and access implementation plan

> **For agentic workers:** Use executing-plans and test-driven-development. Work directly in `/home/erskrayy/Projects/accordcode`.

**Goal:** Finish safe archived-session deletion and process-level tool access restrictions without changing the domain contract.

**Architecture:** Keep session files under the existing private `SessionStore`; use an exclusive session-log lock plus a small deletion marker so an interrupted deletion can be retried. Keep launch restrictions in `ToolAccess`, independent of chat permission mode.

**Tech Stack:** Rust 2024, Unix file locks, JSONL session storage, existing CLI/TUI tests.

**Spec:** User request for AccordCode item 1, 2026-12-24.

## Global Constraints

- Work directly in the repository; preserve existing uncommitted session/access changes.
- No paid API calls, real user sessions/keys, plugin work, MCP work, push, or package publication.
- Use fake data and local mocks; update docs, help, completions, external CONTEXT, and make local commits per completed block.

## Review Focus

- Confirmation must not delete anything; only a closed archived session can be deleted.
- Concurrent windows, symlinks, foreign snapshot files, and neighboring sessions must remain safe.
- An interrupted deletion must be retryable without deleting a new session with the same ID.
- Sandbox and network restrictions must survive mode switches and cover native tools, shell, background jobs, Council, subagents, and headless execution.

## Task 1: Session deletion

- [x] Add failing tests for confirmation, active/archive protection, symlinks, foreign snapshots, neighboring sessions, and partial-deletion recovery.
- [x] Implement `/sessions delete <id>` and `/sessions delete <id> --confirm` in `crates/cli/src/commands.rs`.
- [x] Complete `SessionStore::delete_archived` recovery and lock handling in `crates/cli/src/session.rs`.
- [x] Run focused session/command tests and fix failures.

## Task 2: Access restrictions and documentation

- [x] Run focused sandbox, background-shell, permission-mode, TUI/plain/headless/Council/subagent tests; add regression tests for gaps.
- [x] Update README, `/help`, and shell completions for deletion and launch restrictions.
- [x] Run fmt, clippy, workspace tests, and `git diff --check`; verify the installed binary and update `~/.local/share/accordcode/CONTEXT.md`.
- [x] Create the local commit for this completed block.
