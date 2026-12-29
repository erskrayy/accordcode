# Installed clients and API connections

`accordcode providers --stdio` is the private backend for a local desktop host. It runs one discovery or one turn per process. The existing TUI, headless commands, session files, Council checkpoints and `accordcode claude` bridge keep their original entry points. The Linux desktop exposes these adapters in the Installed clients window. Native turns use the private subprocess pipe, not an HTTP route; the user must acknowledge the selected workspace and the installed client’s own permissions before sending an instruction.

## Choose the billing source before sending a prompt

| Route | Setup in a trusted terminal | Who selects credentials and accounts for usage |
| --- | --- | --- |
| `native` / `codex` | Install [Codex CLI](https://developers.openai.com/codex/cli/). Run `codex login` for your account. For API billing, pipe your own key from a secret manager to `codex login --with-api-key` on stdin. Check `codex login status` privately. | The local [Codex app-server](https://developers.openai.com/codex/app-server/) uses its [configured login](https://developers.openai.com/codex/auth/). |
| `native` / `claude` | Install [Claude Code](https://code.claude.com/docs/en/setup) unchanged. Sign in directly using `claude auth login` or `/login` inside Claude Code. For Console API billing use `claude auth login --console`. Check `claude auth status --text` privately. | The [official CLI](https://code.claude.com/docs/en/cli-reference) uses its own [credential selection](https://code.claude.com/docs/en/authentication). |
| `native` / `opencode` | Install [OpenCode](https://opencode.ai/docs/), run `opencode auth login` and configure an authorized [provider and model](https://opencode.ai/docs/providers/). | [OpenCode ACP](https://opencode.ai/docs/cli/acp/) uses that client's configuration. A provider may charge for use or require separate authentication. |
| `api` | Use Connections or `accordcode connections "$storage" add` and enter the key in the hidden prompt. Use the same storage directory when starting the backend. | AccordCode obtains the saved key through the existing protected store. The configured API endpoint determines charges. |

**Account quotas and API balances are separate.** Discovery checks for executable files and saved metadata only. It cannot verify sign-in, a subscription, remaining quota, prices or model access. Display “managed by client” or “managed by endpoint” and “unknown” where appropriate. An account may have overage billing or organization restrictions. Never automatically switch routes or accounts after a failure.

Authentication takes place outside AccordCode in the installed client. Keep its credential store protected. Use only your own authorized account under the provider's terms. In particular, [Anthropic's credential rules](https://code.claude.com/docs/en/legal-and-compliance#authentication-and-credential-use) distinguish using your unmodified local Claude Code from intermediating subscribers' credentials. Do not use this interface to offer a third-party login or to proxy other users' subscriptions. For a service integration use an authorized API connection.

### Direct APIs and local servers

The API route uses the [existing transport](providers.md) and an exact saved connection ID and model. The usual directory is `${XDG_DATA_HOME:-$HOME/.local/share}/accordcode/connections`. On Linux, supply an unlocked Secret Service collection, `secret-tool` and `gdbus`. For a separate directory, create it with mode `0700`. An installed-client turn does not open the AccordCode connection store.

| Protocol in Connections | Example base URL | Model |
| --- | --- | --- |
| `open_ai_responses` or `open_ai_chat_completions` | `https://api.openai.com/v1` | An authorized API model |
| `anthropic_messages` | `https://api.anthropic.com/v1` | An authorized API model |
| Supported OpenAI-compatible protocol | The provider's HTTPS API base, including any custom prefix | Exact configured model ID |
| `open_ai_chat_completions` | [Ollama](https://docs.ollama.com/api/openai-compatibility) at `http://127.0.0.1:11434/v1` | An installed model tag |
| `open_ai_chat_completions` | [llama.cpp server](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md) at e.g. `http://127.0.0.1:8080/v1` | The server's advertised model or alias |

For a loopback server that ignores authentication, enter a non-secret placeholder such as `local-only` in the key prompt. Existing profiles require a nonempty value. Never supply a cloud key to a local server. Use its own key if the server enforces authentication. Check SSE compatibility, model capabilities and templates separately. Custom headers are metadata, so never place secrets there.

## Desktop integration contract v1

Build with `cargo build --locked -p accordcode`. Start the binary directly, without a shell, using the trusted project as its working directory. Use private pipes for stdin and stdout. Select storage with `providers --stdio --storage DIR` or the normal default. The fixed launch context belongs to the trusted desktop backend. Never expose command construction to a webview, model output or remote caller.

Send UTF-8 JSON objects, one per line including a final LF. The first frame contains `version` and `request`. Input and client frames are capped at 4 MiB including LF. Drain stdout continuously and **keep stdin open until a terminal event** for turns. There is no multiplexing. For concurrent turns launch independent processes. Do not run concurrent turns on the same native session.

### Discover without executing a client

```sh
printf '%s\n' '{"version":1,"request":{"type":"discover"}}' | accordcode providers --stdio | cat
```

Read `capabilities.catalog` followed by `finished`. The array `native` lists `client`, `installed`, `auth`, `billing`, `approvals`, `resume`, `model_selection`, `tool_events`, `usage`, `cancel` and `council`. Disable missing clients. The executable can still reject an incompatible protocol at startup. For OpenCode, `negotiated` requires runtime confirmation via `session_options`. Offer the configured default until the agent reports model choices.

The array `api` lists connection IDs, protocols, adapter support, billing/auth labels, usage, control flags and configured `models`. Model fields include `id`, nullable `tools`, `vision`, `max_output` and effective `reasoning_effort` support. Null means unknown. Treat advertised features as hints, enforce manual disables, and refresh after edits. `store_available: false` indicates missing or incomplete metadata. A readable catalog says nothing about the vault being unlocked. URLs, headers, secret references and native account details are omitted.

### Submit one turn

Examples below are independent initial frames. A native turn can run tools and may cost money. Use explicit user consent before sending it.

```json
{"version":1,"request":{"type":"native","client":"codex","prompt":"Review the staged changes","timeout_ms":300000}}
```

Use `claude` or `opencode` for the other clients. Both `model` and `resume` are optional strings. The default timeout is 300000 ms and the range is 1–86400000 ms including permission waits. Omit `model` to use the client's default. An explicit OpenCode model must be offered and confirmed before a prompt is sent.

```json
{"version":1,"request":{"type":"api","request":{"model":{"connection_id":"saved_id","model_id":"configured-model"},"messages":[{"role":"user","content":[{"type":"text","data":{"text":"Explain this function"}}]}],"tools":[],"limits":{"max_output_tokens":512,"timeout_ms":60000}}}}
```

The inner API request is the existing [NormalizedRequest](contracts.md). Supply previous messages for API history. The private stream reports generated tool calls without arguments or execution authority. Use the existing trusted backend agent loop for API tool execution. Native clients manage their own tooling. They are intentionally unavailable to the API-only Council transport, which requires text-only rounds, usage accounting and output limits. No native turn changes the selected API connection or appends to AccordCode sessions.

### Read events and answer prompts

| `type` | Fields and handling |
| --- | --- |
| `status`, `progress` | `state` or `stage`, for example `starting`, `resuming`, `running`, `thinking` or `permission_denied`. Never parse as assistant prose. |
| `message` | Append `text` exactly once. Deltas may be coalesced or split. Render as untrusted text. |
| `tool` | `id`, `name`, `phase`. Correlate by ID. API `generated` means a complete call was decoded. Native `completed`, `failed`, `declined` or `cancelled` describe execution when reported. |
| `approval` | Show `tool` and `summary` verbatim with allow-once and deny buttons. Keep the random `id` only on this pipe. Never fill in a decision automatically. |
| `approval_closed` | Remove the matching `id`, including withdrawn requests. Clear all outstanding prompts on any terminal event or transport loss. |
| `session` | Store `id` and `resumed` in private host state, scoped by client, user and project. |
| `session_options` | Use the reported `resume` flag and nullable `current_model` when available. OpenCode also reports up to 512 validated `model_choices`. Disable its selector if that list is empty. |
| `reconnect` | `attempt` reports a provider retry or the API transport's bounded retry before any successful response. Keep the pipe open. Never send the prompt again automatically. |
| `context` | `used` and `limit` describe a context snapshot where reported. They do not measure account quota. |
| `usage` | Keep `scope` (`call`, `turn`, `thread`, `session`) with nullable `input`, `output`, `total`, `cached`, `cache_write`, `reasoning`, `cost_usd`. Replace cumulative thread/session snapshots. Do not add scopes together. |
| `finished`, `cancelled`, `error` | Terminal. `finished.reason` contains the domain API finish reason or null for native/discovery. Retain native status such as `max_tokens` or `refusal`. `error.code` is a safe enum. |

For an approval, write exactly one control frame on the same stdin. Replace the example ID with the one just received. Send `false` to deny.

```json
{"type":"decide","id":"0123456789abcdef0123456789abcdef","allow":true}
```

To stop the turn send `{"type":"cancel"}`. EOF, a malformed control, control overflow or termination also cancels. An invalid approval ID aborts the turn. Clients receive a best-effort native interrupt followed by bounded process-group cleanup. Already executed actions or charges cannot be undone. A broken output pipe or overwhelmed consumer can end the stream without a terminal frame. Treat that as an uncertain outcome. A successful process exit alone does not establish turn success.

For a follow-up or recovery after a disconnect, open a new pipe with the same client and project, put the returned session ID in `resume`, and send a new user-approved instruction. Check existing work first. There is no automatic replay, history import or live process reattachment. Codex uses `thread/resume`, Claude requires a UUID, and OpenCode negotiates `session/resume` or `session/load` with old messages suppressed. If unsupported, surface the error. Never silently create a fresh conversation.

Handle `authentication` in the official client or stored connection manager. `unavailable` may mean missing executable, vault or profile. `unsupported`, `invalid_input`, `protocol`, `provider`, `permission_denied`, `busy`, `disconnected` and `timeout` require user review. Version mismatch and invalid initial JSON also return a nonzero exit. Never expose raw stderr or provider diagnostics.

## Safety and compatibility limits

- Use a trusted absolute PATH and an already trusted project. Installed clients may load project instructions, plugins, tools, hooks and slash commands. Their own sandbox, approval policy and existing grants apply. The desktop cannot enforce AccordCode's TUI sandbox on an external client.
- The launch environment allows home, locale, standard XDG paths, session bus and client-specific configuration directories. API key variables, endpoint overrides, proxy variables and inherited login tokens are excluded. Use client-managed credentials or the direct API route when an environment-only setup would fail. Keep client-side logging and persistence under the user's control.
- Native approvals cover reviewable workspace paths and complete recognized commands such as `git status` and `cargo test`. Even build commands may execute project code. File contents, tool outputs, arbitrary arguments, authentication data and raw client frames are withheld. Unrepresentable operations, persistent grants, elevation changes and interactive forms are declined or rejected. Use the official interactive client for those workflows.
- Codex uses app-server stdio. Claude uses print mode with bidirectional stream JSON and the [published SDK host control envelopes](https://github.com/anthropics/claude-agent-sdk-python/tree/main/src/claude_agent_sdk/_internal). The latter can change between versions. OpenCode requires ACP v1. Native input is text only. This backend has Unix process and signal dependencies.
- API usage follows the existing normalized cache counters, whose default is zero. Native counts retain provider semantics. Claude's main-loop input can exclude cache counts and its reported session cost is an estimate. Missing figures stay unknown. Never derive a remaining balance or entitlement from usage.
- Keep prompts, decisions and event streams out of logs. Reflections of the active API key in assistant text are checked across deltas. Common credential patterns in text are masked as an additional precaution. Model text can still contain arbitrary sensitive project data. Keep the entire pipe private.

## Development and verification

The Rust entry point is `accordcode_providers::Providers::run`. Pass a canonicalizable project directory, optional shared store, per-turn cancellation token, bounded control receiver and fallible sink. Keep the sender alive. The return value reports sink delivery failure. Read the terminal event for turn outcome. The event and control enums are in `crates/providers/src/protocol.rs` and `lib.rs`. To add a client, implement the internal `Protocol` state machine, register the executable and capabilities in `catalog.rs`, wire it into `native.rs` and add both frame and subprocess fixtures.

```sh
cargo test --locked -p accordcode-providers -p accordcode-gateway
cargo test --locked -p accordcode --test providers
```

The subprocess suite requires Python 3. It uses temporary homes, projects and executable fixtures on a private PATH. The API suite uses an in-memory vault and loopback SSE. Neither verifies live entitlements, paid endpoints or a particular installed binary.
