# Connections metadata backup design

## Intent

Allow a user to preserve AccordCode connection profiles across a new storage directory without exporting API-key values into a plaintext backup.

## Goals

- Back up connection metadata, model/profile settings and the selected connection.
- Restore the metadata into an empty private connection store.
- Keep every API key in `SecretToolStore`; the backup contains secret references only.
- Make the required post-restore key re-entry explicit and safe.

## Non-goals

- No plaintext key export and no new cryptography dependency in this block.
- No live provider request or real API-key acceptance.
- No OAuth or MCP implementation in this block.

## Approaches

1. **Metadata-only backup with explicit rekey (chosen).** The backup is a private JSON document containing `ConnectionProfile` values and `selected_connection`. Restore validates and atomically installs it into an empty store. Missing keys are reported by the existing acquire path; `rekey` rotates each reference. This uses existing storage and secret-store primitives.
2. **Full encrypted archive.** Includes key values encrypted with a new crypto dependency. This gives self-contained restores but expands dependency, key-management and plaintext-leak review.
3. **Keyring-only backup.** Copies references and relies on the existing OS keyring. It is small but does not survive loss or replacement of the keyring.

## Constraints

- Use `crates/domain` contracts without changing `CONTRACT_VERSION`; no new domain DTO is needed.
- Use existing `FileConnectionStore`, atomic private-file writes and `SecretStore`; no new external packages, reusing the workspace `nix` dependency for platform file flags.
- Only fake secrets and local mocks until separate live acceptance; no paid API.
- Do not modify the installed Claude Code or its configuration.

## Behavior

- `accordcode connections <storage> backup <path>` writes one private JSON file with mode 0600. It refuses a symlink/non-regular destination, symlink components in the path, FIFO source/parent paths (using `O_NONBLOCK` before `fstat`), and a nonempty `pending_cleanup`, so the backup has no stale cleanup journal.
- The document has the existing metadata shape (`version`, `connections`, optional `selected_connection`) and no SecretStore values. Profiles with any custom headers are rejected instead of copying possible key material into plaintext under an arbitrary header name. `pending_cleanup` is empty in a valid backup.
- `accordcode connections <storage> restore <path>` accepts only a validated backup and an empty target with no pending cleanup or active leases. It uses no-follow opening plus inode/path revalidation and atomically installs the document without reading or creating keys.
- Restore preserves IDs and secret references. It does not overwrite a nonempty store; use a new empty storage directory or remove connections first. Active leases are shared across store instances; deleting an unrelated connection remains allowed. Metadata and lease lock files use platform no-follow/nonblocking flags, `fstat`, and inode revalidation so replacement between check/open or lock acquisition is refused.
- After restore, `list` shows profiles, but requests needing a key fail with the existing missing-key error until `rekey <id>` is run. The selected connection is preserved.
- Backup and restore diagnostics never print key values. Errors after an atomic rename must say whether metadata was replaced and durability was not confirmed. CLI backup/restore paths preserve non-UTF-8 values.

## Verification

- Unit tests cover round-trip metadata, no plaintext keys or arbitrary custom-header credentials, invalid/versioned JSON, symlinks/FIFOs and permissions, nonempty-target refusal, cross-instance leases and lock-path replacement, missing-key behavior and rekey after restore.
- CLI tests cover `backup`/`restore` parsing, help and completions.
- Run focused tests with fake `SecretStore`; run formatting, clippy and workspace tests when the user requests verification.
- Update README, quickstart, contracts and external CONTEXT with the exact limits and commands.

## Remaining decisions for implementation plan

- Exact destination-path and atomic-write helpers, reusing existing storage conventions.
- Whether restore should also offer an explicit `--replace` later; it is intentionally not part of this block.
