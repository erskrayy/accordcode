# AccordCode Desktop

## Working local shell

`accordcode-desktop.sh` launches the local `accordcode serve` process on an
ephemeral loopback port (`127.0.0.1`), opens the bundled Web UI in a dedicated
Chromium/Chrome `--app` window with a temporary profile (falling back to
`xdg-open`), and terminates the server and removes the temporary profile when
the window closes or the script receives SIGINT/SIGTERM.

```sh
./desktop/accordcode-desktop.sh --cwd ~/Projects/my-project
```

- No external interfaces are exposed; `accordcode serve` rejects non-loopback
  bind addresses.
- The API token is generated per launch and passed to the browser in the URL
  fragment (`#token=...`), which the Web UI stores only in `sessionStorage`.
- Provider keys stay in the OS keyring on the server side and never reach the
  browser.
- `--no-open` keeps the process in the foreground without launching a browser
  (used by automated smoke checks).

## Full native wrapper blocker

The environment has Node 26 and Chromium, but no preinstalled Electron or Tauri
packages and no network access to fetch them; `webkit2gtk` is also absent
(`pkg-config` lists only `javascriptcoregtk`/GTK, not `webkit2gtk-4.1`). A
self-contained Electron/Tauri executable therefore cannot be built and verified
offline here. The script above is the tested desktop shell around the same Web
UI; it uses the already available local Chromium in app mode.
