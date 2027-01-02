# Platform interfaces: HTTP API, SDK, ACP, Web, Desktop, Remote, Updates

This document describes the external interfaces added on the `parallel/platform`
worktree. All of them reuse the existing AccordCode agent loop, session store,
connection store, tools and background task runner. There is no second agent
core. Only loopback mock providers and dummy keys are used by the tests.

## 1. Local HTTP API (`accordcode serve`)

```sh
accordcode serve \
  --storage ~/.local/share/accordcode/connections \
  --cwd ~/Projects/my-project \
  --port 8787 --token "$ACCORDCODE_API_TOKEN"
```

- Default bind: `127.0.0.1:8787`. Non-loopback `--host` values are rejected.
- Token: `--token`, `--token-file`, or `ACCORDCODE_API_TOKEN`. If omitted, a
  random 256-bit token is generated and printed once as
  `ACCORDCODE_SERVER_TOKEN=...` together with `ACCORDCODE_SERVER_URL=...`
  (`--port 0` chooses an ephemeral port).
- Default sandbox is `workspace-write`; `--sandbox read-only`, `--add-dir` and
  `--no-network` restrict tools further. All API sessions run in `--cwd`.
- Auth: `Authorization: Bearer TOKEN` or `X-Api-Key: TOKEN` (constant-time
  hash comparison). `/api/v1/health`, `/api/v1/version`,
  `/api/v1/openapi.json`, `/devices/pair` and the static Web UI are public;
  everything else requires a valid token.
- Request body limit is 1 MiB; bodies have a 20 s timeout; prompts are limited
  to 32 KiB; sessions only accept IDs matching `session::validate_id`.
- Graceful shutdown on SIGINT/SIGTERM first cancels active generations and
  denies pending permissions, lets SSE streams flush final events, then drains
  in-flight requests for up to 3 seconds.

Endpoints (all under `/api/v1`, versioned; full schema at
`GET /api/v1/openapi.json`):

| Method | Path | Purpose |
|---|---|---|
| GET | `/health` | liveness, version, API version, uptime |
| GET | `/version` | package/contract/API versions |
| GET | `/openapi.json` | OpenAPI 3.1 description |
| GET | `/models` | connections + cached models (never auth/key/headers) |
| GET/PUT | `/desktop/preferences` | read or replace shared desktop settings (admin) |
| GET | `/sessions?archived=false&workspace=current` | list active or archived sessions, pinned first then newest; omit `workspace` to include all folders |
| POST | `/sessions` | create session (`name`, `model`, `connection_id`) |
| GET | `/sessions/{id}` | messages, cost, context, todos, running state |
| PATCH | `/sessions/{id}` | rename, pin, archive or restore (admin); accepts any of `{"name":"Build","pinned":true,"archived":false}`; `name:null` resets title |
| GET | `/sessions/{id}/messages` | message history |
| POST | `/sessions/{id}/fork` | copy an idle session (admin) -> 201 |
| POST | `/sessions/{id}/messages` | send prompt (`text` up to 32 KiB UTF-8, `mode`, `model`, `connection_id`, `budget`, optional `reasoning_effort` supported by selected model) -> 202 |
| GET | `/sessions/{id}/events` | SSE stream (`since=N` or `Last-Event-ID`) |
| POST | `/sessions/{id}/cancel` | cancel active generation |
| GET | `/sessions/{id}/tools` | tool states, permission rules, sandbox limits |
| POST | `/sessions/{id}/permissions/{request_id}` | resolve pending permission |
| POST | `/sessions/{id}/model` | change session model when idle |
| GET/POST | `/tasks` | list / start background tasks (admin) |
| GET | `/tasks/{id}/logs` | task log tail (admin) |
| POST | `/tasks/{id}/stop`, `/queue` | stop / queue follow-up (admin) |
| GET/POST/DELETE | `/devices`, `/devices/pairing`, `/devices/{id}/approve`, `/devices/{id}` | device authorization (admin) |
| GET | `/devices/me` | device approval/file-access status |
| POST | `/devices/pair` | pair using one-time code (public) |

Session detail returns metadata even for archived sessions. Archiving does not delete messages or snapshots. An active generation must stop before its session can be archived; restore an archived session before sending. Reading an old transcript from a different folder is supported, but resuming requires opening its original workspace so tools operate on the correct project.

### Measured usage and local units

The API exposes nullable exact provider token counts; missing provider usage is never synthesized from character counts. In historical sessions, unknown totals remain null instead of zero or estimated numbers. `context.used_tokens` refers only to the last matching provider-reported input and output, while `limit_tokens` requires a provider model catalog limit. `configured_limit_tokens` is the explicit safety budget, not the model's verified limit. `local_history_bytes` is the UTF-8 length of the local normalized history JSON.

`local_input_bytes` and `local_output_chars` are measured normalized request bytes and received response text characters; they do not represent provider tokens. `observed_ttft_ms`, `request_elapsed_ms`, `text_tokens_per_second`, and `local_chars_per_second` are measured when available. `tps` is a request-average rate from reported output tokens and measured elapsed time, not pure decoding throughput. Missing values are null. No tokenizer-dependent guess is presented as exact. `calculated_cost_usd` (or `calculated_total_usd` for a session aggregate) is a calculation from explicitly configured pricing and reported usage, not provider billing; the charge fields `cost_usd` / `total_usd` are null if not available. Internal safety estimates remain private and continue to protect context and budgets.

### Modes, permissions and streaming

`mode` values: `plan` (read-only), `write` (confirm tool writes and `bash` via
permission requests), `auto` (no prompts; still subject to config deny rules
and sandbox). Only one generation may run per session in a server process; a rejected duplicate prompt does not change the session model.

SSE events carry `id`, `event: <type>` and JSON `data` with `type` and
`prompt_id`: `text_delta`, `reasoning_delta`, `tool_start`, `tool_result`,
`permission_request` (with `request_id`, `tool`, `description`, `pattern`),
`metrics`, `message_complete`, `notice`, `error`, `tool_output`,
`agent_finished`, `finished`.
Events are buffered per session (2000 entries) for `since`/`Last-Event-ID`
reconnection; message history remains durable in the session store.
`ACCORDCODE_PERMISSION_TIMEOUT_SECS` (1–3600, default 300) auto-denies an
unanswered permission request.

### Device authorization and file-access consent

1. Admin calls `POST /api/v1/devices/pairing` -> one-time code (10 min TTL).
2. Device calls `POST /api/v1/devices/pair` with `name` and `code` -> gets a
   device token in `pending` state; only `GET /devices/me` works until approved.
3. Admin calls `POST /api/v1/devices/{id}/approve` with
   `{"allow_files": true|false}`. Devices are limited to session operations;
   admin-only routes return 403.
4. Without `allow_files`, a device may only send `plan` prompts; `write`/`auto`
   are rejected with 415. Revocation invalidates subsequent requests, and an
   open device event stream closes at the next authorization check (including
   the 300 ms keepalive). Frames already delivered or buffered and actions
   already accepted are not undone by revocation.

Device pairing and approval are scoped to the server's canonical workspace
directory, independently of its shared account/session storage. A code issued
in one project cannot be redeemed in another, and a scoped device token cannot
authenticate to another project. The paired device can list only sessions
recorded for that canonical workspace, including archived sessions; all
session-ID endpoints apply the same scope check and return 404 for a foreign
session. The administrator still sees retained history across workspaces.

On upgrade from the older global `devices.json` registry, existing unscoped
device tokens and pairing codes are rejected by the upgraded server. The old
file is left untouched and is not imported: the owner must re-pair each device
in the intended project. New scoped registries are private files keyed by the
SHA-256 of the canonical workspace path. Same-workspace server processes
reload the registry under a file lock on each authorization and mutation. A
busy or invalid registry fails closed; refresh/retry if another server is
updating it. Stop older unscoped server processes during the upgrade.

Credential-free regression against three real HTTP server processes sharing one
storage directory (two projects and a canonical-path alias):

```sh
ACCORDCODE_BIN="$PWD/target/debug/accordcode" python3 tests/platform/test_device_scope.py
```

## 2. SDKs (not published)

### TypeScript (`sdk/typescript`)

Zero dependencies, native `fetch` streams, Node 22.18+/26 type stripping.

```ts
import { AccordCodeClient, AccordCodeError } from "./sdk/typescript/src/index.ts";

const client = new AccordCodeClient({
  baseUrl: "http://127.0.0.1:8787",
  token: process.env.ACCORDCODE_TOKEN!,
});
const session = await client.createSession({ name: "demo" });
for await (const event of client.prompt(session.id, "Inspect the repo", { mode: "plan" })) {
  if (event.data.type === "text_delta") process.stdout.write(event.data.text ?? "");
  if (event.data.type === "permission_request") {
    await client.resolvePermission(session.id, event.data.request_id!, "allow");
  }
}
```

Provides sessions/history/models/model switch, send prompt, SSE stream with
reconnect (`streamEvents`, `prompt`), cancel, tools, permissions, tasks, device
pairing/approval, and typed `AccordCodeError` (`status`, `kind`, `body`).
Examples: `sdk/typescript/examples/`. Integration test:
`sdk/typescript/tests/sdk.test.ts`.

### Python (`sdk/python`)

Standard-library only (`urllib`), same surface (`AccordCodeClient`, `prompt`,
`stream_events` with reconnect/on_reconnect, permissions, tasks, devices,
`AccordCodeError`). Examples: `sdk/python/examples/`. Tests:
`sdk/python/tests/test_sdk.py`.

## 3. ACP and editors

`accordcode acp [--storage DIR] [--cwd DIR] [--sandbox ...] [--no-network]`
speaks newline-delimited JSON-RPC 2.0 over stdio (Agent Client Protocol):

- `initialize` -> `protocolVersion` 1, `agentCapabilities` (`loadSession`,
  prompt/mcp capabilities), `authMethods`, `agentInfo`.
- `session/new` / `session/load` (`cwd` must match the process working
  directory), `session/prompt`, `session/cancel`, `session/close`.
- Streaming `session/update`: `agent_message_chunk`, `agent_thought_chunk`,
  `tool_call`, `tool_call_update`; history replay on `session/load`.
- Permissions: agent sends `session/request_permission` with allow/deny/
  always options; the client response is mapped to the existing permission
  reply. Tool calls run in write/confirm mode by default.
- Unknown methods return JSON-RPC `-32601`; invalid prompts `-32602`;
  EOF cancels active generations, drains pending responses and exits 0.

Mock-client test: `python3 tests/platform/test_acp.py`.

### Editor setup

- **VS Code**: minimal local extension in `extensions/vscode` (not published).
  Install via "Developer: Install Extension from Location..." and run
  **AccordCode: Open Chat (ACP)**; configure `accordcode.path` and
  `accordcode.storage`. It implements the ACP client, streaming output, tool
  cards, permission buttons and cancel.
- **Any ACP editor**: configure the agent command as
  `accordcode acp --cwd <workspace>` (typically launched with the workspace as
  the process working directory), stdin/stdout JSON-RPC, no auth method.

## 4. Web UI (`web/`)

Served by `accordcode serve` at `/` (`index.html`, `app.js`, `styles.css`,
embedded at compile time). Features: token gate stored in `sessionStorage`,
session list/create, model and mode selection, streamed assistant output,
markdown/code/diff rendering (HTML-escaped), tool cards, permission
allow/deny/always buttons, stop/cancel, cost and context stats, responsive
sidebar on mobile. The provider API key never reaches the frontend: `/models`
only returns connection metadata and model IDs. Browser check: `python3 tests/platform/test_web.py` loads the real UI in
headless Chromium and drives it through Chrome DevTools Protocol (create chat,
stream reply, approve a tool permission, cancel a slow generation, check the
mobile layout, verify no token/key appears in the DOM).

## 5. Desktop (`desktop/`)

The [native GTK desktop](../desktop/README.md) embeds the web client in
WebKitGTK and manages private loopback servers per workspace. Build the Arch
package with `makepkg` in `desktop/`. The desktop guide covers shortcuts,
native key entry, provider capabilities and mock tests.

## 6. Remote control (`accordcode remote`)

```sh
# Admin (same server):
accordcode remote http://127.0.0.1:8787 --token "$ADMIN" pair-code
accordcode remote http://127.0.0.1:8787 --token "$ADMIN" devices
accordcode remote http://127.0.0.1:8787 --token "$ADMIN" approve dev-... --allow-files

# Device (separate process, private token file mode 0600):
accordcode remote http://127.0.0.1:8787 pair laptop CODE --token-file ~/.config/accordcode/device.json
accordcode remote http://127.0.0.1:8787 --token-file ~/.config/accordcode/device.json status
accordcode remote http://127.0.0.1:8787 --token-file ~/.config/accordcode/device.json sessions
accordcode remote http://127.0.0.1:8787 --token-file ~/.config/accordcode/device.json new --name task
accordcode remote http://127.0.0.1:8787 --token-file ~/.config/accordcode/device.json \
  prompt ses-... "Inspect files" --mode plan --approve-tools
accordcode remote http://127.0.0.1:8787 --token-file ~/.config/accordcode/device.json cancel ses-...
accordcode remote http://127.0.0.1:8787 --token-file ~/.config/accordcode/device.json watch ses-...
```

Only HTTPS or loopback HTTP URLs are accepted; the token file is bound to its
server URL. `prompt`/`watch` stream SSE and reconnect with the last event ID
(8 retries, `--no-reconnect` disables). Permissions are denied unless
`--approve-tools`; without explicit `--allow-files` consent only `plan` mode
is allowed. Each server has its own storage/workspace, so sessions and tokens
are isolated between servers. Two-process test: `python3
tests/platform/test_remote.py`.

## 7. Installation and updates

Use the [signed installation, update and recovery guide](release-trust.md). The Linux installer, standalone Rust command and GTK host share one release client. Its pins are compiled into the CLI and distributed with the trusted bootstrap. The v2 manifest covers exact filenames, lengths and SHA-256 values. Legacy digest-only documents are rejected.

- For matched updates use `bash scripts/install.sh` from an authenticated, owner-pinned checkout.
- For independent standalone installs use `accordcode update --check --json` or `accordcode update --apply`. Optional flags include `--manifest URL_OR_PATH`, `--binary PATH` and `--target TRIPLE`.
- For development use `bash scripts/install.sh --source . --version 0.0.1` from a clean trusted Git tree.
- The release workflow compares two frozen builds. Its output is an unsigned candidate for independent owner review. No publishing or tag mutation takes place.

## Verification performed

```sh
export CARGO_TARGET_DIR=$PWD/target
cargo fmt --all -- --check
cargo clippy --workspace --locked --offline --all-targets -- -D warnings
cargo test --workspace --locked --offline
git diff --check
node --check web/app.js && node --check extensions/vscode/extension.js
ACCORDCODE_BIN=$PWD/target/debug/accordcode node --test sdk/typescript/tests/sdk.test.ts
python3 -m unittest -v sdk/python/tests/test_sdk.py
python3 tests/platform/test_acp.py
python3 tests/platform/test_remote.py
python3 tests/platform/test_update.py
python3 tests/platform/test_web.py
```

SDK/ACP/remote/Web scripts use an isolated temporary storage/workspace, a
loopback mock provider (`tests/platform/mock_provider.py`) and dummy API keys
stored temporarily in the OS keyring (`secret-tool store` then
`secret-tool clear`). If the Secret Service is locked or unavailable those
scripts cannot run; the cargo test suite and installer/update tests remain
runnable without it.

## Limitations and blockers

- No cloud machines, paid infrastructure, deployment, push or publication.
- ACP supports text prompts only (no image/audio/embedded context, no MCP
  servers); `session/prompt` uses write/confirm permission mode.
- The packaged desktop requires GTK 3 and WebKitGTK 4.1. Other platforms can
  use the web client with a running AccordCode server.
- The HTTP API stores no per-device session scoping beyond workspace/storage
  isolation: an approved device can access all sessions in that server's
  storage/workspace (and cannot switch workspace).
- Real provider/SSE interoperability was not tested; all checks use a local
  mock provider and dummy credentials.

### Local native connection configuration

`POST /api/v1/desktop/connections` is an administrator-only endpoint for
creating a model connection without a terminal (including a fresh embedded
Android guest). Accepts exactly `name`, `base_url` (HTTPS or loopback HTTP),
`protocol` (`open_ai_chat_completions`, `open_ai_responses`,
`anthropic_messages`), `model_ids` (1–32 IDs) and nonempty `api_key`.
The engine writes the credential only to its existing OS Secret Service,
selects the created profile and returns 201 with ID/name/active and cleanup
status. Credentials are never returned or placed in connection metadata.
Paired devices cannot create connections. The Android native UI submits the
masked field directly to its trusted authenticated loopback engine, not the WebView.

### Execution-only workspace broker

Run `accordcode serve --execution-only --cwd /path/to/workspace --storage /private/engine-state`
on the local guest. The process exposes no web chat, session, model or provider
routes. Existing data on disk is retained without migration or deletion; the
owner explicitly trusts the selected workspace through the established
`POST /desktop/workspace {"trust":true}` flow. Ordinary remote servers also
expose the authenticated broker to administrators and devices with explicit
workspace file consent. Management, pairing and health remain separate.

All broker paths below use `/api/v1` and existing workspace bearer authentication.

- `GET /execution/capabilities`: workspace, actual tool schemas, available flag
  and unavailable reason.
- `POST /execution/prepare` with `{"name":"read_file","input":{"path":"README.md"}}`
  returns `operation_id`, exact human-readable `description`, and
  `requires_confirmation`. No tool executes at prepare.
- `POST /execution/{id}/run` with `{"approve":true}` dispatches that immutable
  operation exactly once and returns `output`, `is_error`, `diff`,
  `files_changed`. Mutations, shell and MCP always require explicit per-operation
  owner confirmation; nonmutating file reads may be approved by the client only
  when `requires_confirmation` is false.
- `POST /execution/{id}/cancel` with `{}` denies a pending operation or cancels
  an active one. IDs expire after 120 seconds before dispatch and cannot be
  replayed, transferred to another caller, or used after relevant workspace
  policy, selected mutation target or configured MCP server changes.

Only workspace files, Git inspection, one-shot shell and configured MCP are
available. Host paths/credential environment, extra directory grants, full
access, interactive/background shell, browser, provider and Scout tools are
not exposed. Shell is always sandboxed with no network (120 seconds maximum);
if Bubblewrap cannot create the required namespace, it fails closed.
MCP uses the original configured server, separate consent for every list/call,
and respects the daemon's network/readonly policy. Shell and broad traversal
are conservatively unavailable when saved deny rules could be bypassed.
Direct protected credential paths, symlinks, and hardlinked files are rejected.
Do not place provider secrets in project files or commands; an explicitly
approved shell command can read project files within its sandbox.
