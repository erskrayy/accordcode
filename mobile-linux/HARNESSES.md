# Optional original agent CLIs (Debian guest)
The AccordCode engine remains the default. The optional guest manager installs
the original Codex CLI, Claude Code or OpenCode individually, only after explicit
consent. It is not a subscription broker or a substitute client. Vendor terms,
authentication eligibility, billing and rate limits remain those of the
individual provider. No login tokens are copied into AccordCode or Android.

Run from a non-root foreground Debian guest terminal (not the Android shell).
For an updated guest, the release needs to place the verified `harness.py`
inside the guest. Do not fetch and pipe another vendor's installer into bash.

~~~sh
python3 /path/to/harness.py status
python3 /path/to/harness.py install codex --yes
python3 /path/to/harness.py install claude --yes
python3 /path/to/harness.py install opencode --yes
# Only install the ones you want. Optional --version X.Y.Z pins stable versions.
python3 /path/to/harness.py update codex --yes
python3 /path/to/harness.py login codex --project default
python3 /path/to/harness.py run codex --project default
~~~

Choose an existing project in ~/Projects. Login is interactive in the native
vendor CLI: Codex device authentication (account must permit it), Claude's
official auth login, or OpenCode's own provider chooser. Follow the vendor's
instructions on the phone. Do not copy token files, cookies or account passwords
into the app. No paid call is performed during installation or status.

All downloads are fixed official release sources using HTTPS, stable releases
only. Codex uses the full official standalone Linux package, including code-mode
host, ripgrep and sandbox helper; OpenCode uses the official standalone Linux
binary archive. Both require SHA-256 from the official GitHub Releases API.
Claude Code uses Anthropic's native binary, verifies the detached signed manifest
against the documented pinned release-key fingerprint, then checks its SHA-256.
If the signature, digest, required component or version check fails, the new
release is not activated. No root packages are installed by the manager.
Claude verification uses Debian gpgv or full GPG if already installed (Debian
signed repository). It fails closed if neither is available. A minimum of 2 GiB guest disk is requested for safe staging;
old releases are deliberately retained so updates do not disrupt active agents.
Existing unmanaged CLI installations and authentication configuration are not
overwritten.

Claude Code officially recommends a 4 GiB minimum. AccordCode offers an
experimental 2 GiB launch option; full workloads may need more. The default
1.5 GiB guest remains below the experimental threshold. Increase the VM's assigned memory only
after checking physical phone capacity, and restart gracefully; no auto-memory
change is made. Other tools may also require more memory for demanding work.

## Integration contract
Manager actions are a fixed enum; do not pass arbitrary shell commands, custom
download URLs, credentials, executable paths or arbitrary CLI arguments from
Android. `status` writes a JSON array (no network or native execution); each
record has `client`, `state` (managed/external/not_installed), `memory_ok`,
`launch_ready`, `minimum_guest_mib` and, if managed, `version`, `sha256` and
`provenance`. Install/update emit progress on stderr and a JSON receipt on
stdout. Only explicit opt-in should invoke install/update with `--yes`.
Failures return nonzero and preserve the previous active version. An external
installation is reported rather than replaced. Login/run use a foreground
TTY only and must not be captured or sent to the API logs.

Managed executables appear in ~/.local/bin; the existing Rust native-provider
catalog can discover these through a trusted guest PATH which includes
~/.local/bin. Its native protocol and approval integration must be verified
against the actual installed version independently before presenting any
harness as an integrated Android chat provider. The current manager provides
the actual native TUI in a guest terminal, not the Android transport. Native
CLIs apply their own normal sandbox/permission mechanisms inside the guest;
there is no promise that these equal AccordCode's workspace-only tool policy.
Never add approval-bypass flags or mount extra Android directories.

Official sources:
- Codex: https://github.com/openai/codex , official releases from
  https://github.com/openai/codex/releases
- Claude: https://code.claude.com/docs/en/setup (requirements and signed
  manifest verification), https://code.claude.com/docs/en/cli-reference
- OpenCode: https://opencode.ai/docs/ , https://github.com/anomalyco/opencode/releases

## Private interactive terminal bridge

A separate guest process can provide the unmodified native CLI terminal through
private framed stdin/stdout pipes. Launch as the guest user; do not expose it as
a raw public socket, WebView JS interface, or arbitrary SSH shell route.

~~~sh
python3 /verified/guest/package/harness_pty.py run opencode --project default --rows 24 --cols 80
python3 /verified/guest/package/harness_pty.py login codex --project default --rows 24 --cols 80
~~~

Only managed harnesses, `login|run`, and an existing validated non-symlink
workspace are accepted. The bridge creates a controlling PTY within the guest
and preserves the original vendor approval/authentication/TUI experience.
It never starts a shell on the user's behalf, and no arbitrary CLI flags or
credentials are accepted. Stdio is newline-delimited UTF-8 JSON:

- Bridge → caller: `{"type":"ready","client":"opencode","action":"run"}`
- Bridge → caller: `{"type":"output","data":"<base64 terminal bytes>"}`
- Bridge → caller: `{"type":"exit","code":0}` when the CLI exits.
- Caller → bridge: `{"type":"input","data":"<base64 terminal bytes>"}`
- Caller → bridge: `{"type":"resize","rows":24,"cols":80}`
- Caller → bridge: `{"type":"cancel"}` terminates the terminal session.

Use a proper terminal emulator to render raw byte streams (ANSI, UTF-8
split across frames, cursor positioning, alternate screens); don't display
as Markdown or interpret terminal escapes as app commands. Forward touch-key
input, Ctrl-C, terminal resize, and normal vendor login prompts. Preserve
interactive input; never mirror authorization codes, passwords, tokens or
terminal transcripts to logs, notifications, analytics, database, or network.
The private caller must own the terminal transport and stop it when the user
closes the screen. Do not automatically reuse the terminal as an AI tool route.

Max dimensions 500×500; input payload 64 KiB per frame, frame 96 KiB, queues
bounded to 1 MiB; backpressure pauses guest output instead of growing memory.
Cancel, input disconnect, broken output, malformed frames and process signals
close and terminate the child terminal session. Sessions are bounded to
24 hours. The bridge kills the PTY's own session/process groups, including
normal child jobs, not unrelated sessions; a vendor-managed daemon that
intentionally detaches into a new session remains the native CLI's responsibility.
No TCP listener, remote endpoint, token storage, terminal transcript, auto-login,
or paid inference is implemented by this bridge. The Android transport and UI
must supply authenticated private stdio and lifecycle integration separately.

## Embedded Android admin API

The guest platform server registers these routes only with a loopback bind,
the actual non-root Debian `accord` account, an existing canonical
`/home/accord/Projects/NAME` workspace, and root-owned non-writable scripts
`/usr/local/lib/accordcode/harness.py` and `harness_pty.py`. Older guests and
ordinary desktop return 404. All routes require the server's administrator
Bearer token; pending and approved paired-device tokens return 403.
Responses use no-store. There is no arbitrary shell, executable, project path,
URL, API key, raw process log or transcript route.

| Method | Route | Request / response |
|---|---|---|
| GET | `/api/v1/harnesses` | `{"harnesses":[...]}` manager status |
| POST | `/api/v1/harnesses/install` | `{"client":"codex","action":"install","confirm":true,"version":""}` → `{"id":"..."}` (`update` also supported; stable numeric version optional) |
| GET | `/api/v1/harnesses/jobs/{id}` | `{"id":"...","state":"running|done|error","progress":"...","receipt":{...}}`; receipt only on success |
| POST | `/api/v1/harnesses/jobs/{id}/cancel` | `{"ok":true}` |
| POST | `/api/v1/harnesses/terminal` | `{"client":"opencode","action":"run","rows":24,"cols":80}` → `{"id":"..."}` (`login` also supported) |
| GET | `/api/v1/harnesses/terminal/{id}/poll` | immediate `{"frames":[...],"closed":false}`, maximum four frames each |
| POST | `/api/v1/harnesses/terminal/{id}/input` | PTY input, resize, cancel frames as above → `{"ok":true}` |

The server chooses its current validated guest project; no project is
accepted from the request. It supports one active install/update or terminal,
not both, with cryptographically random IDs (no time-derived fallback).
Install jobs are bounded to 20 minutes and their single result expires after
25 minutes from submission. Install progress is fixed safe text; errors are
generic and cannot expose credentials or subprocess responses.
Poll every 150–250 ms while displaying the terminal. Polling is immediate,
drains at most four frames (~44 KiB base64 payload), and expires the child PTY
after 30 seconds without polling. Decoded input max 32 KiB per request, body
max 48 KiB, bounded input/output queues with backpressure. Close the terminal
explicitly with a cancel frame. The maximum terminal lifetime is 24 hours;
the server also shuts down the child on engine shutdown. No terminal output
is persisted; any final unread frames are discarded after 30 seconds.
Poll results are consume-on-read; on loss of an HTTP response don't replay
uncertain input automatically. Close/reopen the terminal if the stream is lost.
