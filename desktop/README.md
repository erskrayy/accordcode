# AccordCode for Arch Linux

## Install or update both CLI and desktop

For Arch Linux, install the dependencies listed in [PKGBUILD](PKGBUILD) first,
including an unlocked Secret Service implementation. For example:

```sh
sudo pacman -S --needed base-devel git rust bubblewrap ripgrep python-gobject gtk3 webkit2gtk-4.1 libayatana-appindicator libsecret
```

Update as your regular user. The desktop and CLI have to be updated together;
`cargo install` alone only replaces the terminal executable.

```sh
installer="$(mktemp)"
curl -fL --proto '=https' https://raw.githubusercontent.com/erskrayy/accordcode/main/scripts/install.sh -o "$installer" && bash "$installer"
~/.local/bin/accordcode-desktop --version
~/.local/bin/accordcode-desktop
```

The official source checkout and locked Cargo dependencies are built locally.
A source archive for engine 0.1.5 is attached to release tag 1.0.0. The installer does not
download an unauthenticated desktop binary. To pin an exact revision pass
`--ref <40-character commit SHA>` or `--ref 1.0.0`, or for your own committed checkout use
`bash scripts/install.sh --source "$PWD"`. Existing launchers are backed up
on migration. New launches use one generation selected by an atomic
`current` pointer in `${XDG_DATA_HOME:-$HOME/.local/share}/accordcode-app`.
A failed build keeps the previous generation, and old generations remain
available for deliberate manual rollback. A desktop entry is created in
`${XDG_DATA_HOME:-$HOME/.local/share}/applications`.
User configuration, connection keys and session storage are not part of
the installation. Quit the old tray process before launching the updated
application. Make sure `~/.local/bin` is first in PATH if another Cargo or
system installation exists.

For Arch packaging from a local checkout:

```sh
cd desktop
makepkg -si
/usr/bin/accordcode-desktop --version
```

This package recipe pins the official release's source asset and SHA-256.
It builds engine 0.1.5 from the release named 1.0.0, not the mutable parent
checkout. See [AUR package staging and migration](AUR-PUBLISHING.md) for
the private recipe, publication conditions, dependencies and safe transition
from the curl installation.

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
Council continuation uses the existing session transcript and starts a new
run. It cannot restore an interrupted phase. The optional limit under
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
is written into API history. Council and API chat remain separate.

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
python tests/platform/test_web.py --native
python tests/platform/test_web.py --desktop-api
python tests/platform/test_web.py
cargo test -p accordcode --test platform_server
```
