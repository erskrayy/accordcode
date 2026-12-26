# Platform integration notes

The platform modules (`crates/cli/src/platform/`) did not modify
`agent.rs`, `tools.rs`, `session.rs`, `background.rs`, the TUI, `gateway`,
`domain`, `council` or `connections`. They reuse the existing public surface:

- `Platform` opens `connections::Store`, `ConfigStore`, `SessionStore` and
  `HttpModelTransport<SecretToolStore>`, matching `terminal::run_with_cancel`.
- Prompts call `agent::run_chat` with `AgentRun` (system prompt from
  `agent::base_system_prompt`, model/connection from the persisted session,
  `PermissionPolicy::ConfirmWrites` for `write`, `AllowAll` for `plan`/`auto`,
  read-only for `plan`). `SessionEvent::UserMessage` is appended to the
  existing `SessionLog`; `run_chat` persists assistant/tool/usage events.
- Permission requests are delivered unchanged via `AgentEvent::PermissionRequest`;
  the platform stores the `oneshot::Sender` under a generated `request_id` and
  answers with `PermissionReply::{Allow,Deny,AllowAlways,DenyAlways}`. Timeouts
  and cancellation answer `Deny` so the agent loop never hangs.
- Cancellation uses `accordcode_domain::Cancellation` passed to `run_chat`.
- Session model changes append a `SessionEvent::SessionStart` with the
  original `created_at` timestamp so `SessionState::apply` updates
  `connection_id`/`model` without changing creation time.
- Background tasks are started and stopped through the existing CLI
  (`accordcode --bg ...`, `accordcode tasks ...`) using `current_exe()`; logs
  and state are read from `<storage>/tasks/<id>/{state,log}`.
- Model listing reads `connections::Store::list` and `models::cache_models`;
  auth references, headers and keys are deliberately omitted.
- Graceful shutdown reuses `Platform::open` state; no background worker code
  was duplicated.

If a future change needs agent-loop hooks (for example streaming permission
tool-call IDs or structured ACP tool content), the smallest integration point
is adding `tool_call_id` to `AgentEvent::PermissionRequest` in `agent.rs` and
forwarding it in `runner.rs`; no second loop is required.
