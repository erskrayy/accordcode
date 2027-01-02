# Settings import

Open Settings → Import settings, choose source and scope, preview, select individual items, and confirm the exact changes.

## Supported local settings

- Claude Code: `~/.claude/settings.json`, project `.claude/settings.json` and `.claude/settings.local.json` (local wins). Model only when its exact ID already exists on the active API-key connection; supported reasoning level; restrictive plan startup only.
- Codex: `~/.codex/config.toml` or project `.codex/config.toml`: root `model`, `model_reasoning_effort`, `model_context_window` only. Exact model already configured on the existing active API connection. Settings profiles, includes, custom home paths and provider definitions are unsupported.
- Antigravity: documented CLI `~/.gemini/antigravity-cli/settings.json`: light/dark theme, supported verbosity as conversation detail, restrictive plan startup, compatible model if configured. Desktop/IDE account state and modular rules are not migrated.
- Standalone rule files (AGENTS.md, CLAUDE.md or GEMINI.md at supported fixed locations) may be previewed only via separate opt-in. The full literal text must be explicitly selected. Suspicious credential-like content is withheld. Existing rules are appended, not replaced. Already-loaded workspace AGENTS.md/CLAUDE.md are excluded from duplicate imports.
- Project reasoning/context changes use `.accordcode/config.local.json` only if already independently trusted. No import operation grants workspace trust, changes tools or permissions, or bypasses a security requirement.

Sources: [Claude Code settings](https://code.claude.com/docs/en/settings), [Codex configuration](https://developers.openai.com/codex/config-reference), [Codex instructions](https://developers.openai.com/codex/guides/agents-md), [Antigravity CLI reference](https://antigravity.google/docs/cli/reference/), [Antigravity rules](https://antigravity.google/docs/rules/).

## Security and application

Authenticated loopback administrator only. Bounded reads of regular fixed paths; linked files, devices, FIFOs, and unsafe or oversized paths rejected. Read-only source. Preview revision binds source and destination content, selected eligible fields and active connection. All items unchecked initially. Additional confirmation required. Apply writes only selected destination values; per-field result reports any partial failure. Secrets, passwords, accounts, provider URLs, permissions, hooks, MCP launch commands, plugins and network operations are not imported. Review instruction text before consenting: future agents may follow its contents under existing trust policy.
