# Local MCP servers

AccordCode supports installed **stdio MCP servers** through Settings → MCP servers.
Remote HTTP/SSE MCP servers and arbitrary environment injection are not supported
by this transport. It does not download packages or auto-import project configuration.

Enter a unique ID, an absolute executable path, and a JSON array of arguments.
Specify an installed executable outside all model-writable directories.
Do not put tokens or passwords in command-line arguments. The process inherits
no API credentials, account cookies, custom endpoint variables, or user HOME.
It receives only a minimal runtime environment; provider-specific login is not
automatically forwarded.

Save and enable the configuration before Test for an explicit initialize/tools/list
exchange (including paginated catalogs) in a trusted workspace. Enable the server to offer it to a
trusted workspace's write-capable agent. Models may discover it via
`mcp_list` and use its reported schema via `mcp_call`; all calls including
discovery require one-time permission showing server ID and the exact requested
tool arguments. Existing Allow Always rules and Auto mode cannot bypass this
permission. Read-only, Plan and no-network modes disable both MCP tools.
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

Tests use local fixture stdio processes only. Production launch requires
functional Bubblewrap; container hosts that block nested namespaces may report
an unavailable transport.

The owner-only backend exposes `GET /api/v1/desktop/mcp/health` for static
inspection without launching anything. It reports executable/configuration and
policy status, not protocol liveness. `GET /api/v1/desktop/mcp` returns a revision;
include it when changing a nonempty configuration with `PUT`. Removing entries
also requires `confirmed_removals` containing exactly those IDs, or use
`DELETE /api/v1/desktop/mcp/{id}` with `{ "confirm": "id", "revision": "…" }`.
Deletion changes configuration only and preserves the installed executable.
