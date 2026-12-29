# AccordCode for Arch Linux

Build from the checkout with the pinned Rust toolchain and Arch base-devel.
Install the dependencies listed in [PKGBUILD](PKGBUILD), including an unlocked
Secret Service implementation for API keys.

```sh
cd desktop
makepkg -si
accordcode-desktop
```

For development, run `cargo build --locked --bin accordcode` from the repository
root, then `desktop/accordcode-desktop.sh --cwd "$PWD"`. Rebuild after editing
web assets, which are compiled into the server. The launcher prefers the debug
build. Set ACCORDCODE_BIN to an absolute trusted binary path to override it.
The packaged engine is private to /usr/lib/accordcode, so an existing CLI
installation can coexist. No browser or system service is required.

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

## Native boundary and future providers

GTK 3 and WebKitGTK 4.1 host the existing web client. Windows for one folder
share an ephemeral context and a Rust server bound to 127.0.0.1 on a random
port. The host reads the generated bearer from a private stdout pipe. The page
clears the bootstrap fragment and uses sessionStorage and authenticated fetch.
The bearer grants local admin access. Keep the bundled frontend trusted.
Navigation is restricted to the server and fixed, user-initiated host actions.
Quit from the tray to end all workspace servers.

The native dialog reads `connections DIR list-json` for profile metadata,
`capabilities.api_protocols` and the reserved `capabilities.native_clients`
list. Rust receives a new API key through `connections DIR add-stdin` on stdin
without a newline. Only the OS keyring stores it. No key-entry form or
credential retrieval bridge exists in the web client.

An adapter can advertise native client names there and expose usable models
through authenticated GET /api/v1/models with connection ID, model IDs and
active status. Implement sign-in actions in the native host only once the
provider crate defines its contract. Keep authentication, tokens and client
state outside the web API. No OAuth or subscription adapter ships here.

## Local checks

Run these from the checkout root. The Python checks use a loopback mock,
temporary storage and a disposable dummy key in Secret Service. The native
check needs the running graphical desktop. The browser check uses Chromium
and Node for the shared web UI.

```sh
node web/app.test.cjs
python tests/platform/test_web.py --native
python tests/platform/test_web.py --desktop-api
python tests/platform/test_web.py
cargo test -p accordcode --test platform_server
```
