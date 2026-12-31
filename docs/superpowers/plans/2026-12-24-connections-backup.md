# Connections metadata backup implementation plan

> **For agentic workers:** Use executing-plans and test-driven-development. Work directly in `/home/erskrayy/Projects/accordcode`.

**Goal:** Add safe metadata-only backup and restore for API connections without exporting key values.

**Architecture:** Reuse `FileConnectionStore` document validation and atomic private-file persistence. Backup refuses a pending cleanup journal; restore accepts only an empty target and does not read or create secrets. Existing `rekey` rotates missing references after restore.

**Tech Stack:** Rust 2024, Unix file locks and permissions, JSON, existing `SecretStore`.

**Spec:** `docs/superpowers/specs/2026-12-24-connections-backup-design.md`.

## Global Constraints

- No new external packages, domain DTO changes or `CONTRACT_VERSION` change; reuse the existing workspace `nix` dependency for platform file flags.
- Only fake secrets and local mocks; no paid API or real-key acceptance in this block.
- Do not modify Claude Code, its files or global settings.
- Update README, quickstart, contracts, completions and external CONTEXT; make one local commit without push.

## Review Focus

- Backup never contains API-key values and has mode 0600.
- Pending cleanup is not silently discarded.
- Restore never overwrites a nonempty store or creates keys implicitly.
- Symlinks, FIFOs, invalid JSON and wrong versions leave the target unchanged.
- All custom headers are rejected for backup so arbitrary credential names cannot leak key material.
- Metadata and lease lock paths use platform no-follow/nonblocking opens and inode revalidation.
- `rekey` after restore rotates the reference and restores request access.

## Task 1: Store backup and restore

**Files:**
- Modify: `crates/connections/src/store.rs`.
- Test: `crates/connections/tests/storage.rs`.

- [x] Add failing tests for metadata round-trip, no plaintext keys, missing-key/rekey behavior, pending cleanup, nonempty target, symlinks and invalid input. Run `cargo test -p accordcode-connections --locked --offline metadata_backup` and confirm compilation fails because the methods do not exist.
- [x] Implement `FileConnectionStore::backup(path)` and `restore(path)` with existing document validation, locking and atomic private-file writes.
- [x] Run the focused tests and confirm they pass.

## Task 2: CLI and user documentation

**Files:**
- Modify: `crates/cli/src/connections.rs`, `completions/accordcode.bash`, `completions/_accordcode`, `completions/accordcode.fish`, `README.md`, `docs/quickstart.md`, `docs/contracts.md`.

- [x] Add `backup <path>` and `restore <path>` to `connections` help and dispatch; update all completions and documentation with the metadata-only/rekey semantics.
- [x] Run focused CLI checks and `git diff --check`.

## Task 3: Final verification and handoff

- [x] Run `cargo fmt --all -- --check`, `cargo clippy --workspace --locked --offline --all-targets -- -D warnings`, `cargo test --workspace --locked --offline`, and inspect the final diff.
- [x] Update `~/.local/share/accordcode/CONTEXT.md` with actual results and create a separate local commit for this block. Do not push or start OAuth/MCP in this commit.
