# MCP servers and native authentication

AccordCode supports installed **stdio MCP servers** and **Streamable HTTP** through Settings → MCP servers. It does not download packages, auto-import project configuration or inject arbitrary subprocess environments. HTTP JSON and request-scoped SSE responses are supported; requests run in separate bounded sessions, with best-effort cancellation and no automatic replay of uncertain operations. New or modified entries must first be saved disabled; enable explicitly before an explicit connection test.

Enter a unique ID, an absolute executable path, and a JSON array of arguments.
Specify an installed executable outside all model-writable directories.
Do not put tokens or passwords in command-line arguments. The process inherits
no API credentials, account cookies, custom endpoint variables, or user HOME.
It receives only a minimal runtime environment; provider-specific login is not
automatically forwarded.

Save and enable the configuration before Test for an explicit initialize/tools/list
exchange (including paginated catalogs) in a trusted workspace. Enable the server to offer it to a
trusted workspace's write-capable agent. Models may discover it via
`mcp_list` (tools, resources, prompts) and use its reported schema via `mcp_call` (kind `tool`, `resource` or `prompt`); all calls including
discovery require one-time permission showing server ID and the exact requested
tool arguments. Existing Allow Always rules and Auto mode cannot bypass this
permission. Read-only, Plan, no-network and full-access modes disable both MCP tools. The exact current saved configuration is checked again after approval and before execution.
MCP tool output is untrusted data which is returned to the model and recorded
with the conversation when session persistence is enabled.

MCP executes inside Bubblewrap using the workspace runtime mounts and an exact
executable; unsupported layouts fail closed without an unsandboxed fallback.
Workspace scripts may be supplied as explicitly configured arguments; outside
dependencies must be mounted through authorized workspace directories or the
runtime paths. The config lives in private `mcp-servers.json`, outside
model-writable workspace directories. Servers are disabled by default.
Each discovery or call starts its own process and performs a bounded handshake
and request (15 second total timeout, 256 KiB messages, 128 tools, at most 8
catalog pages). Cancellation terminates and reaps the process. Stateful MCP
servers that require process reuse are not supported yet.

Tests use local fixture stdio and HTTP/HTTPS processes only. Production launch requires
functional Bubblewrap; container hosts that block nested namespaces may report
an unavailable transport.

The owner-only backend exposes `GET /api/v1/desktop/mcp/health` for static
inspection without launching anything. It reports executable/configuration and
policy status, not protocol liveness. `GET /api/v1/desktop/mcp` returns a revision;
include it when changing a nonempty configuration with `PUT`. Removing entries
also requires `confirmed_removals` containing exactly those IDs, or use
`DELETE /api/v1/desktop/mcp/{id}` with `{ "confirm": "id", "revision": "…" }`.
Deletion changes configuration only and preserves the installed executable.

## Native desktop authentication

Save the exact HTTP server first, disabled. In **Settings → MCP servers**, click
**Manage authentication in native Settings**. This link is available only in the
native GTK Desktop host and carries only the saved server ID/revision. The WebView
never receives tokens, authorization codes, PKCE verifier/state, or editable
credential references. The native dialog displays the exact endpoint and current
status, and allows:

- **Set / rotate bearer:** enter the token in the masked native password entry.
  The engine receives it only on local subprocess stdin; it is not passed in
  command arguments, configuration JSON, logs, or model context. No arbitrary
  provider/other-server keyring ref can be selected. Credential values live in
  the OS Secret Service under the separate `application=accordcode-mcp` namespace,
  distinct from provider connection keys. A generation-specific reference binds
  the fd-pinned storage directory identity (device/inode), exact server ID and exact endpoint. v3 refs do not reuse earlier unbound/path-only references. New or rotated auth
  disables the server until separately enabled. Before changing endpoint or ID,
  or deleting a server, remove its credential in the native dialog.
- **OAuth sign in:** explicitly approve discovery of the configured resource.
  `WWW-Authenticate` Bearer `resource_metadata` is honored on the saved origin;
  RFC 9728 path/root well-known fallback is supported. Select an advertised
  issuer; RFC 8414/OIDC discovery validates the exact issuer and advertised
  code + S256 PKCE support. Use an owner-registered public client ID, an actual
  owner-published HTTPS Client ID Metadata Document (CIMD) if advertised, or
  explicitly approve RFC 7591 dynamic registration of a public native
  **AccordCode Desktop** client if the server advertises it. No borrowed client
  IDs or fabricated hosted metadata. Register native dynamic-port loopback
  redirect `http://127.0.0.1/mcp/oauth/callback/<issuer hash>` as shown in the
  dialog; the exact per-attempt URL includes the allocated port. A system browser
  opens only after explicit confirmation; choose the account and approve scopes
  at the authorization server. The loopback listener uses a random port, exact
  Host/path, one-time high-entropy state and PKCE verifier; validates RFC 9207
  `iss` if advertised/present; rejects duplicates, wrong state/issuer/redirect,
  denial, timeout and cancel without storing credentials. Authorization and token
  requests carry the exact saved endpoint as RFC 8707 `resource`. Token response
  resource/audience and parseable JWT `aud`/`iss` mismatches are rejected (negative
  checks only; JWT signatures and opaque token audiences are the resource
  server's responsibility). A known positive expiry is required; JWT `exp`
  can only shorten it. An expired token is never attached to MCP requests.
- **Refresh OAuth** is explicit and available only if a refresh token and validated
  issuer token endpoint exist. The request uses the bound issuer, public client
  ID and same resource. It refuses redirects, expanded scopes or mismatched
  audience; stores any replacement refresh credential and new generation, leaves
  server disabled. The agent never auto-refreshes or replays an uncertain action.
- **Remove locally** clears association and disables the server before deleting
  the keyring item. **Revoke and remove** explicitly sends RFC 7009 revocation to
  the advertised issuer endpoint for refresh/access token, then removes locally;
  on network/redirect/revocation failure the association stays disabled for
  explicit retry or local removal. A local removal does not revoke a remote grant.
  Inactive generation references are journaled privately, without credential
  contents, before keyring changes. If deletion or a process interruption leaves
  an orphan, **Clean inactive entries** retries only inactive entries and never
  clears a currently active reference. Legacy unbound references from the previous
  MCP patch cannot be used; re-enter or remove their association. Existing legacy
  keyring entries are not automatically deleted since they may be shared.

Security boundaries: discovery/authorization needs the trusted, restricted
workspace; browser and network operations require explicit native consent.
One consistent OAuth network policy v3 applies to discovery, metadata, DCR/CIMD, authorization destination preflight, token exchange, explicit refresh/revocation and the authenticated HTTP MCP resource. HTTPS only except when both the configured resource and the target are explicitly literal loopback/localhost for development. Arbitrary names resolving to loopback are not exempt. All DNS answers are checked against the same conservative IPv4/IPv6 ranges in Python and Rust; any private, mapped, special/non-public, or mixed answer fails closed. The selected approved address is pinned to each app-controlled socket with original TLS SNI and hostname validation; app requests use no proxies, redirects or retries. OAuth endpoints must not contain any prefilled query or fragment (including `scope`, `request`, `request_uri`, percent-encoded/case variants, and empty `?`); the native client constructs all authorization parameters itself. Strict metadata arrays require bounded distinct strings, required `code` and `S256`, and explicit `token_endpoint_auth_methods_supported: ["none", …]`; missing/scalar/malformed auth-method metadata does not default to public-client auth. DCR response must explicitly confirm `none`; CIMD redirect/grant arrays are validated. Protected metadata is same configured origin and authorization/token/registration/revocation endpoints are same selected issuer origin. Scheme/authority syntax rejects userinfo, noncanonical numeric hosts, unsafe ports and ambiguous authorities. Immediately before handing the clean authorization URL to the isolated system browser, the initial destination is revalidated; browser-owned subsequent navigation and its DNS/redirects are not pinned by AccordCode. Browser isolation is retained, no app token is sent to the browser, and callback issuer/state plus the pinned token endpoint remain independently checked.
These deliberate constraints reject some cross-origin deployments. No secret
fallback to disk. Keyring data is a bounded encoded bundle (not encryption by
itself; protection is the OS Secret Service); authentication status only is
returned to the native host. Exact access/refresh token echoes are withheld before
UI/model/session exposure. This is not a scanner for arbitrary obfuscated data.
Cancellation cannot undo an account grant already approved by the user; no token
will be committed after cancellation; provider account grants may need revocation.


## Import preview

Paste a Claude Code JSON document containing `mcpServers`, or a Codex TOML
configuration containing `[mcp_servers.NAME]` tables, in the import panel.
The parser does not read other files, expand variables, download or run code,
or modify settings. It previews supported entries disabled; existing IDs are
not overwritten. Unsupported fields (including env, headers, credential
references, working directory and legacy SSE) and credential-shaped arguments
are skipped rather than copied. A supported bare executable name is resolved
only against fixed system runtime directories; unresolved commands are skipped.
Review every command/argument yourself; opaque argument values cannot reliably
be identified as secrets. Add disabled drafts, Save, then explicitly enable
or test. Preview text is cleared after the request and is not stored.


## Reproducible private QA

```sh
cargo test --workspace --locked
cargo test --locked --bin accordcode mcp -- --nocapture
cargo test --locked --bin accordcode mcp::tests::sandboxed_stdio_fixture -- --ignored --nocapture
cargo build --locked --bin accordcode
python3 tests/platform/test_mcp_oauth.py
ACCORDCODE_BIN=$PWD/target/debug/accordcode tests/platform/mcp_fixture_keyring.sh python3 tests/platform/test_mcp_oauth.py --native-engine
ACCORDCODE_BIN=$PWD/target/debug/accordcode tests/platform/mcp_fixture_keyring.sh python3 tests/platform/test_mcp_agent.py
ACCORDCODE_BIN=$PWD/target/debug/accordcode CHROME_BIN=/path/to/chromium python3 tests/platform/test_mcp_web.py
ACCORDCODE_BIN=$PWD/target/debug/accordcode CHROME_BIN=/path/to/chromium python3 tests/platform/test_settings_web.py
node --test web/app.test.cjs
```

Only mock account credentials and local HTTPS certificates are used in these test fixtures. The application uses the actual Secret Service namespace, not a plaintext fallback. Modern stateless-only MCP transport 2026-07-28, deprecated HTTP+SSE, server-initiated HTTP RPC, SSE resume/long-lived subscriptions, resource templates and state shared across separate approved operations are outside this patch. Confidential clients, arbitrary header/env injection and automatic refresh/replay are not supported.
