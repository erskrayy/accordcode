// Minimal local VS Code extension that talks to `accordcode acp` over stdio.
// Not published; load via "Developer: Install Extension from Location...".
const vscode = require("vscode");
const { spawn } = require("child_process");
const os = require("os");
const path = require("path");

function activate(context) {
  const command = vscode.commands.registerCommand("accordcode.openChat", () => {
    const panel = vscode.window.createWebviewPanel(
      "accordcodeChat",
      "AccordCode",
      vscode.ViewColumn.Beside,
      { enableScripts: true, retainContextWhenHidden: true },
    );
    const workspace = vscode.workspace.workspaceFolders && vscode.workspace.workspaceFolders[0]
      ? vscode.workspace.workspaceFolders[0].uri.fsPath
      : process.cwd();
    const config = vscode.workspace.getConfiguration("accordcode");
    const executable = config.get("path") || "accordcode";
    const storage = config.get("storage") || "";
    const args = ["acp", "--cwd", workspace];
    if (storage) args.push("--storage", storage);
    const child = spawn(executable, args, { cwd: workspace, stdio: ["pipe", "pipe", "pipe"] });
    let buffer = "";
    let nextId = 0;
    const pending = new Map();
    const output = [];

    const post = (message) => panel.webview.postMessage(message);
    const send = (message) => {
      if (!child.stdin.destroyed) child.stdin.write(JSON.stringify(message) + "\n");
    };
    const request = (method, params) => new Promise((resolve, reject) => {
      const id = ++nextId;
      pending.set(id, { resolve, reject });
      send({ jsonrpc: "2.0", id, method, params });
    });

    child.stderr.on("data", (chunk) => post({ type: "status", text: `stderr: ${chunk.toString()}` }));
    child.on("exit", (code) => post({ type: "status", text: `accordcode acp exited (${code})` }));
    child.on("error", (error) => post({ type: "error", text: `Cannot start ${executable}: ${error.message}` }));
    child.stdout.on("data", (chunk) => {
      buffer += chunk.toString();
      let index;
      while ((index = buffer.indexOf("\n")) !== -1) {
        const line = buffer.slice(0, index).trim();
        buffer = buffer.slice(index + 1);
        if (!line) continue;
        let message;
        try { message = JSON.parse(line); } catch { continue; }
        if (message.id !== undefined && message.method && message.method === "session/request_permission") {
          post({ type: "permission", requestId: message.id, params: message.params });
          continue;
        }
        if (message.id !== undefined && !message.method) {
          const waiter = pending.get(message.id);
          if (waiter) {
            pending.delete(message.id);
            if (message.error) waiter.reject(new Error(message.error.message || "ACP error"));
            else waiter.resolve(message.result);
          }
          continue;
        }
        if (message.method === "session/update") {
          const update = message.params.update;
          if (update.sessionUpdate === "agent_message_chunk" && update.content && update.content.text) {
            output.push(update.content.text);
            post({ type: "delta", text: update.content.text });
          } else if (update.sessionUpdate === "agent_thought_chunk" && update.content && update.content.text) {
            post({ type: "thought", text: update.content.text });
          } else if (update.sessionUpdate === "tool_call" || update.sessionUpdate === "tool_call_update") {
            post({ type: "tool", update });
          }
        }
      }
    });

    panel.webview.html = `<!doctype html><html><head><meta charset="utf-8"><style>
      body { font-family: var(--vscode-font-family); color: var(--vscode-foreground); padding: 10px; }
      #log { white-space: pre-wrap; border: 1px solid var(--vscode-panel-border); padding: 10px; min-height: 200px; max-height: 55vh; overflow: auto; }
      #tools { font-size: 12px; opacity: .85; margin: 8px 0; white-space: pre-wrap; }
      textarea { width: 100%; min-height: 70px; box-sizing: border-box; }
      button { margin: 4px 4px 4px 0; }
    </style></head><body>
      <div id="tools"></div>
      <div id="log"></div>
      <textarea id="prompt" placeholder="Message AccordCode (ACP)..."></textarea>
      <button id="send">Send</button><button id="cancel">Cancel</button>
      <div id="perm"></div>
      <script>
        const vscode = acquireVsCodeApi();
        const log = document.getElementById('log');
        const tools = document.getElementById('tools');
        const perm = document.getElementById('perm');
        let current = '';
        let sessionId = null;
        document.getElementById('send').onclick = async () => {
          const text = document.getElementById('prompt').value.trim();
          if (!text) return;
          document.getElementById('prompt').value = '';
          log.textContent += '\\n\\nYou: ' + text + '\\nAccordCode: ';
          current = '';
          vscode.postMessage({ type: 'prompt', text });
        };
        document.getElementById('cancel').onclick = () => vscode.postMessage({ type: 'cancel' });
        window.addEventListener('message', (event) => {
          const message = event.data;
          if (message.type === 'delta') { current += message.text; log.textContent += message.text; log.scrollTop = log.scrollHeight; }
          else if (message.type === 'thought') { tools.textContent += '[thinking] ' + message.text + '\\n'; }
          else if (message.type === 'tool') { tools.textContent += (message.update.sessionUpdate + ': ' + (message.update.title || message.update.toolCallId) + ' [' + (message.update.status || '') + ']\\n'); }
          else if (message.type === 'status') { tools.textContent += message.text + '\\n'; }
          else if (message.type === 'error') { log.textContent += '\\nError: ' + message.text; }
          else if (message.type === 'permission') {
            perm.innerHTML = '';
            const label = document.createElement('div');
            label.textContent = 'Permission required: ' + message.params.toolCall.title;
            perm.appendChild(label);
            for (const option of message.params.options) {
              const button = document.createElement('button');
              button.textContent = option.name;
              button.onclick = () => { vscode.postMessage({ type: 'permission', requestId: message.requestId, optionId: option.optionId }); perm.innerHTML = ''; };
              perm.appendChild(button);
            }
          }
        });
      </script>
    </body></html>`;

    const ready = (async () => {
      try {
        await request("initialize", {
          protocolVersion: 1,
          clientCapabilities: { fs: { readTextFile: true, writeTextFile: true }, terminal: false },
          clientInfo: { name: "accordcode-vscode", version: "0.0.1" },
        });
        const session = await request("session/new", { cwd: workspace, mcpServers: [] });
        sessionId = session.sessionId;
        post({ type: "status", text: "Connected via ACP" });
      } catch (error) {
        post({ type: "error", text: error.message });
      }
    })();

    panel.webview.onDidReceiveMessage(async (message) => {
      await ready;
      if (!sessionId) return;
      if (message.type === "prompt") {
        try {
          const result = await request("session/prompt", {
            sessionId,
            prompt: [{ type: "text", text: message.text }],
          });
          post({ type: "delta", text: `\n[${result.stopReason}]` });
        } catch (error) {
          post({ type: "error", text: error.message });
        }
      } else if (message.type === "cancel") {
        send({ jsonrpc: "2.0", method: "session/cancel", params: { sessionId } });
      } else if (message.type === "permission") {
        send({
          jsonrpc: "2.0",
          id: message.requestId,
          result: { outcome: { outcome: "selected", optionId: message.optionId } },
        });
      }
    });
    panel.onDidDispose(() => {
      try { child.stdin.end(); } catch {}
      setTimeout(() => { if (child.exitCode === null) child.kill(); }, 500);
      const cleanup = { dispose() {} };
      context.subscriptions.push(cleanup);
    });
    context.subscriptions.push({ dispose: () => { try { child.kill(); } catch {} } });
  });
  context.subscriptions.push(command);
}

function deactivate() {}

module.exports = { activate, deactivate };
