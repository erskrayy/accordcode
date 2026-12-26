# AccordCode local VS Code extension (not published)

Minimal working extension that launches the local `accordcode acp` stdio process.
It is intentionally not packaged or published.

1. Build AccordCode locally (`cargo build --release`) and ensure `accordcode` is
   on `PATH`, or set `accordcode.path` to the binary path.
2. Open the workspace folder you want AccordCode to work in.
3. In VS Code run **Developer: Install Extension from Location...** and select
   this `extensions/vscode` directory.
4. Optionally set `accordcode.storage` to an isolated storage directory.
5. Run the command **AccordCode: Open Chat (ACP)**.

The extension implements `initialize`, `session/new`, `session/prompt`,
streaming `session/update` notifications, `session/request_permission` buttons,
and `session/cancel`.
