// Zero-dependency Chrome DevTools Protocol smoke test for the AccordCode Web UI.
// Usage: node web_cdp.mjs <baseUrl> <token> <debugPort>
const [baseUrl, token, debugPort] = process.argv.slice(2);
if (!baseUrl || !token || !debugPort) {
  console.error("usage: web_cdp.mjs <baseUrl> <token> <debugPort>");
  process.exit(2);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function getPageTarget() {
  for (let attempt = 0; attempt < 100; attempt++) {
    try {
      const response = await fetch(`http://127.0.0.1:${debugPort}/json/list`);
      const targets = await response.json();
      const page = targets.find((target) => target.type === "page" && target.webSocketDebuggerUrl);
      if (page) return page;
    } catch {}
    await sleep(100);
  }
  throw new Error("No DevTools page target");
}

class Cdp {
  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    ws.addEventListener("message", (event) => {
      const message = JSON.parse(event.data);
      if (message.id && this.pending.has(message.id)) {
        const { resolve, reject } = this.pending.get(message.id);
        this.pending.delete(message.id);
        if (message.error) reject(new Error(message.error.message || "CDP error"));
        else resolve(message.result);
      }
    });
  }
  send(method, params = {}) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  async evaluate(expression) {
    const result = await this.send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (result.exceptionDetails) {
      throw new Error(result.exceptionDetails.text || "Evaluation failed");
    }
    return result.result.value;
  }
}

async function waitFor(cdp, description, expression, timeoutMs = 10000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const value = await cdp.evaluate(expression);
    if (value) return value;
    await sleep(100);
  }
  const body = await cdp.evaluate("document.body.innerText.slice(0, 2000)");
  throw new Error(`Timed out waiting for ${description}; page text: ${body}`);
}

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

const target = await getPageTarget();
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  ws.addEventListener("open", resolve, { once: true });
  ws.addEventListener("error", reject, { once: true });
});
const cdp = new Cdp(ws);
await cdp.send("Page.enable");
await cdp.send("Runtime.enable");
await cdp.send("Page.navigate", { url: `${baseUrl}/#token=${token}` });

// Token gate boots into the app and loads models/sessions from the API.
await waitFor(cdp, "app shell boot", "!document.getElementById('app-shell').hidden && document.getElementById('session-list') !== null");
await waitFor(cdp, "models loaded", "document.getElementById('connection-summary').textContent.includes('Mock')");
await waitFor(cdp, "sessions and models rendered", `
  document.querySelectorAll('#model-select option').length >= 1 &&
  document.querySelectorAll('#session-list .session-item').length >= 1
`);
const leaked = await cdp.evaluate("document.documentElement.outerHTML");
assert(!leaked.includes(token), "token must not remain in DOM");
assert(!leaked.includes("dummy-web-key"), "provider key must never reach the browser");

// Create a new chat through the UI and send a prompt.
await cdp.evaluate("document.getElementById('new-chat').click()");
await waitFor(cdp, "new session opened", "!!document.querySelector('#session-list .session-item.active')");
const sessionId = await cdp.evaluate("document.querySelector('#session-list .session-item.active').dataset.id");
assert(sessionId && sessionId.startsWith("ses-"), "new session id expected");

await cdp.evaluate(`(() => {
  const input = document.getElementById('prompt-input');
  input.value = 'Hello browser stream';
  input.dispatchEvent(new Event('input', { bubbles: true }));
  document.getElementById('composer').requestSubmit();
})()`);
await waitFor(cdp, "streamed assistant reply", "[...document.querySelectorAll('.message.assistant .content')].some(e => e.textContent.includes('Mock reply: Hello browser stream'))");
await waitFor(cdp, "generation finished", "document.getElementById('stop-btn').hidden && document.getElementById('send-btn').disabled === false");
await waitFor(cdp, "usage updated without an invented price", "document.getElementById('cost-stat').textContent === 'Cost: — (10 in / 5 out)'");

// Tool permission prompt: approve through the Web UI.
await cdp.evaluate(`(() => {
  const input = document.getElementById('prompt-input');
  input.value = 'USE_WRITE_TOOL browser';
  input.dispatchEvent(new Event('input', { bubbles: true }));
  document.getElementById('composer').requestSubmit();
})()`);
await waitFor(cdp, "permission prompt", "document.querySelector('.permission-box') !== null");
await cdp.evaluate("document.querySelector('.permission-box button[data-decision=\"allow\"]').click()");
await waitFor(cdp, "permission resolved", "document.querySelector('.permission-box') === null");
await waitFor(cdp, "tool completed and reply streamed", `
  [...document.querySelectorAll('.tool-status')].some(e => e.textContent === 'done') &&
  [...document.querySelectorAll('.message.assistant .content')].some(e => e.textContent.includes('TOOL_DONE'))
`);
await waitFor(cdp, "second generation finished", "document.getElementById('stop-btn').hidden");

// Cancel a slow generation using the stop button.
await cdp.evaluate(`(() => {
  const input = document.getElementById('prompt-input');
  input.value = 'SLOW browser';
  input.dispatchEvent(new Event('input', { bubbles: true }));
  document.getElementById('composer').requestSubmit();
})()`);
await waitFor(cdp, "partial output before cancel", "[...document.querySelectorAll('.message.assistant .content')].some(e => e.textContent.includes('partial'))");
await cdp.evaluate("document.getElementById('stop-btn').click()");
await waitFor(cdp, "cancelled generation finished", "document.getElementById('stop-btn').hidden && document.getElementById('status-stat').textContent === 'Ready'");

// Mobile layout check through Emulation.
await cdp.send("Emulation.setDeviceMetricsOverride", {
  width: 390, height: 844, deviceScaleFactor: 2, mobile: true,
});
const mobile = await cdp.evaluate(`(() => {
  const sidebar = document.getElementById('sidebar');
  const open = document.getElementById('open-sidebar');
  const fixed = getComputedStyle(sidebar).position === 'fixed';
  const openVisible = getComputedStyle(open).display !== 'none';
  open.click();
  const opened = sidebar.classList.contains('open');
  return { fixed, openVisible, opened };
})()`);
assert(mobile.fixed && mobile.openVisible && mobile.opened, `mobile layout failed: ${JSON.stringify(mobile)}`);

ws.close();
console.log(`WEB_CDP_OK ${sessionId}`);
