# AccordCode 0.0.1 for Arch Linux

## Install or update both CLI and desktop

For Arch Linux, install the dependencies first,
including an unlocked Secret Service implementation. For example:

```sh
sudo pacman -S --needed curl openssl bubblewrap ripgrep util-linux python python-gobject gtk3 webkit2gtk-4.1 libayatana-appindicator libsecret
```

A normal user can update both components from an authenticated checkout with owner-pinned public keys. The unprovisioned source checkout deliberately rejects distribution installs. See the [owner procedure and bootstrap command](../docs/release-trust.md). Bash and Fish can both run the command below.

```sh
bash scripts/install.sh
```

Python 3.11+ and OpenSSL 3 verify signed releases. Use the complete digest-pinned command from the owner when installing without Git. Rerun after interruption to resume a transfer.
Existing launchers are backed up
on migration. New launches use one generation selected by an atomic
`current` pointer in `${XDG_DATA_HOME:-$HOME/.local/share}/accordcode-app`.
A failed download or installation keeps the previous generation, and old generations remain
available for deliberate manual rollback. An exact reinstall is a no-op; a different or corrupt generation is replaced only after verification. A desktop entry is created in
`${XDG_DATA_HOME:-$HOME/.local/share}/applications`.
User configuration, connection keys and session storage are not part of
the installation. Quit the old tray process before launching the updated
application. Make sure `~/.local/bin` is first in PATH if another Cargo or
system installation exists.

For development, run `desktop/accordcode-desktop.sh --cwd "$PWD"` from
the repository root. The development launcher rebuilds compiled web assets
on each launch when needed. Installed launchers select the matched adjacent
engine rather than a stale binary from PATH. Override ACCORDCODE_BIN only
for deliberate tests with a trusted, absolute binary path.

Without --cwd the app opens ~/Desktop. If that folder is missing, the native folder chooser opens. The default storage directory is
$XDG_DATA_HOME/accordcode/connections (normally ~/.local/share/accordcode/connections).
Override with --storage or ACCORDCODE_STORAGE. Use --sandbox read-only for
read-only tools. Workspace-write retains the engine's approval checks.
Opening a folder does not grant trust to its local instructions.

| Shortcut | Action |
| --- | --- |
| Ctrl K | Search history |
| Ctrl N | New chat |
| Ctrl Shift N | New window |
| Ctrl O | Open another folder |
| Ctrl , | Settings (including Connections) |
| Ctrl Enter | Send even when Enter inserts a new line |
| Esc | Stop generation when no dialog or menu is open |
| Ctrl W | Close window, hide the last one to the tray |
| Ctrl Q | Quit and stop local servers |
| Shift Enter | New line in composer |

Select an existing profile or create a new one in Connections. Enter the API
endpoint without credentials, the protocol, model IDs and key separately.
The entire prompt, including inserted text files and filenames, must fit in 32 KiB of UTF-8.
Drafts are kept per task in the current window until reload or disconnect.
Settings are shared by windows using the same storage directory. Reopen other
windows to pick up changes to language, theme, transcript and composer preferences.
Historical multi-agent sessions are read-only. The optional limit under
Дополнительно is checked after usage arrives. Unknown prices are excluded
from dollar totals, so a dollar limit cannot guarantee a billing cap.

## Installed clients

Open **Settings → Connections → Installed clients** (also available in the tray).
Choose Codex CLI, Claude Code or OpenCode. Refresh checks the executable through
the Rust adapter, without running it or reading an account. Set up the official
client in your own terminal; installation does not establish sign-in, model
availability, remaining quota or billing. This route never changes the active
API connection, forwards a saved API key, or automatically switches providers.

For a trusted project, check **I trust this workspace to run installed clients**,
write an instruction, and click **Send to client**. The selected client can
run its own project hooks and tools under its own permissions, not AccordCode's
workspace sandbox. Native turns are disabled in read-only windows. A pending
tool request needs **Allow once** or **Deny**. **Stop** requests cancellation;
closing the panel also cancels, but cannot undo work already performed.

The conversation continues in the same window only when the client reports
resume support. **New conversation** discards the window's local transcript
and in-memory resume ID, not the official client's history. No native session
is written into API history.

## Native boundary

GTK 3 and WebKitGTK 4.1 host the existing web workspace. Windows for one
folder share an ephemeral context and a Rust server bound to 127.0.0.1 on
a random port. The host reads a bounded startup handshake from a private pipe.
The page clears its bootstrap fragment and uses authenticated fetch. The bearer
grants local admin access. The bundled frontend must be trusted.
Navigation is restricted to the server and fixed, user-initiated host actions.
Closing a project's last window stops its workspace server, unless that window
is the last app window and remains available in the tray. Quit stops all servers.

The Connections dialog reads profile metadata using `connections DIR list-json`.
New API keys go through `add-stdin` to the OS keyring; the WebView has no key-entry
or credential-retrieval bridge. The installed-client window uses a separate private
`providers --stdio` pipe for each turn; it does not expose prompt, session or
approval controls to HTTP. See [native provider protocol](../docs/native-providers.md).

## Local checks

Run these from the checkout root. The Python checks use a loopback mock,
temporary storage and a disposable dummy key in Secret Service. The native
check needs the running graphical desktop. The browser check uses Chromium
and Node for the shared web UI.

```sh
python3 tests/platform/test_native_clients.py
ACCORDCODE_TEST_GTK=1 ACCORDCODE_TEST_ENGINE="$PWD/target/debug/accordcode" python3 tests/platform/test_native_clients.py
node web/app.test.cjs
python desktop/probe_gtk.py
python tests/platform/test_web.py --native
python tests/platform/test_web.py --desktop-api
python tests/platform/test_web.py
cargo test -p accordcode --test platform_server
```

### Linux terminal and SSH agent

The native project chooser can grant the selected trusted workspace access to
the local owner's SSH-agent socket and read-only SSH configuration. It is off
by default; use the checkbox or explicitly launch
`accordcode-desktop --host-environment`. Normal Desktop workspaces recover user
PATH for compatible commands without automatically exposing SSH credentials.
See [Linux terminal execution](../docs/linux-terminal.md) for PTY usage and limits.

### Voice dictation (optional, local)

Tap the composer microphone to record, tap Stop to transcribe (maximum 60
seconds), or Cancel to discard. Unfocusing/closing the workspace also cancels
dictation. The result is inserted as editable draft text, never submitted.
AccordCode uses the default **microphone** of local PulseAudio or PipeWire-Pulse
(not a monitor source), and runs whisper.cpp locally. Audio stays in RAM;
the host never sends audio to providers, the engine, or the network.

Install PulseAudio utilities (`parec` and `pactl`; Arch package
`libpulse`) and `whisper-cli` from your distribution or the
[official whisper.cpp project](https://github.com/ggml-org/whisper.cpp).
The CLI must be installed as a trusted executable in `/usr/bin`,
`/usr/local/bin`, or `~/.local/bin`, rather than the opened workspace.
The first microphone click prompts for the optional multilingual base model
(142 MiB, SHA-256 verified against the pinned upstream revision). After
one-time setup, dictation works offline.

For manual setup, download the pinned
[base model](https://huggingface.co/ggerganov/whisper.cpp/blob/0b364b566045a405be7225ee1e415a073e04da77/ggml-base.bin)
as `ggml-base.bin` outside the project, in
`${XDG_DATA_HOME:-~/.local/share}/accordcode/voice/`. Verify SHA-256:
`60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe`.
The native host rejects an altered or wrong-size model.

Android uses the phone's on-device speech recognizer only, on Android 12+
with an installed offline speech service/language. Grant microphone permission
when prompted, then tap the microphone again. Android may finish a recording
automatically after silence. There is no fallback to online speech recognition,
and no microphone access for remote paired workspaces.

### Isolated browser (build 10032, Desktop Linux)

Open **Browser** from the desktop toolbar/tray or press `Ctrl+B`. This opens a
separate native WebKitGTK window; it is not the privileged workspace WebView
or a copy of the user's normal browser profile. Enter a public HTTPS address
and use the native Back/Forward/Reload controls. Closing the window discards
its ephemeral session. The browser does not support local development previews,
loopback, intranet, file URLs or private IPs in this build. Browser and API
connections do not spoof third-party clients; the API connection editor shows
the real default `AccordCode/0.0.1` User-Agent.

For a trusted local Desktop project, tool-capable models can request
`browser.navigate`, `read`, `click`, `scroll`, `back`, `forward`, or
`reload` via the single `browser` tool. A requested navigation opens a
visible native confirmation; approve once to visit and share bounded text from
that public origin. On a manually opened page, explicitly enable **Share this
page with assistant**. Every agent translation of an element into a click
requires a fresh read (element ID + snapshot), shows the exact label /
destination for one-time approval, and revalidates the element before
dispatch. Browser navigation / history actions require a native confirmation,
not a second chat prompt. Cross-origin redirects and manual navigations revoke
sharing. Close or disable sharing to revoke. Navigation result may say
"started"; read again after loading. The assistant never receives input field
values, cookies, browser storage, arbitrary JS, authentication pages, or shell
access from this tool. Do not share sensitive pages; shared text is sent to
the selected model and may become part of the chat history. Web content,
including any requests embedded in pages, is untrusted. Programmatic element
clicks are real DOM click events, not guaranteed to be accepted as trusted
hardware gestures by all websites.

Technical isolation: separate ephemeral WebKit context and TLS-failing
network configuration, no workspace URI/bridge, no file chooser/downloads,
no popups or authentication prompts, public-only HTTPS CONNECT proxy resolving
and pinning each destination to global addresses (refuses IP literals, private
DNS/IP, non-443 ports and non-HTTPS), browser permission denials, sandbox enabled
by default. The native browser host accepts requests only from the same
workspace server's exact Linux PID/UID through a private 0600 Unix socket; the
engine verifies the desktop parent's PID/UID too. If a restrictive environment
blocks AF_UNIX, ordinary Desktop can still start and the automated browser tool
is not advertised. Paired, remote, read-only/Plan, untrusted or no-network
sessions cannot use the browser tool. Browser UI/API functionality does not
grant access outside the allowed workspace.

Testing: the production GTK/WebKit code was exercised with a harmless
synthetic HTML fixture through the actual native view on Debian WebKitGTK
2.54.3/Xvfb. Read-sharing gate, removal of input values, denial, approved DOM
click, updated visible page text and stale snapshot rejection passed. The
test process used WebKit's explicit sandbox override only for inert fixture
QA because the cloud host had no /sys/block for Bubblewrap; do not use that
override for browsing. The installed/native Arch/Wayland environment,
public website compatibility, and Unix peer channel were not exercised on
physical hardware; public local-only and schema/transport boundary tests
were run where supported. No published release/signing key was used.

Upgrade note: signed Linux bundles from build 10032 require both
`desktop/browser_panel.py` and `desktop/browser_support.py`, verified as
fixed archive members. Older signed bundles are still accepted by the new
client only as the complete legacy member set. A previously installed
pre-10032 strict updater does not know these new members: use the new
owner-authenticated installer/bootstrap (or a trusted source install) for
the first upgrade; do not bypass archive checks or signatures.
