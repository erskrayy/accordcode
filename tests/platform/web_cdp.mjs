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
const desktop = ["--settings-only","--council-only","--transcript-only"].includes(process.argv[5]) && process.argv[7];
await cdp.send("Page.navigate", { url: `${baseUrl}/#token=${token}${desktop ? "&desktop=1&workspace="+encodeURIComponent(process.argv[7]) : ""}` });

// Token gate boots into the app and loads models/sessions from the API.
await waitFor(cdp, "app shell boot", "document.getElementById('app-shell')?.hidden === false && document.getElementById('session-list') !== null");
await waitFor(cdp, "models loaded", "document.getElementById('connection-summary').textContent.includes('Mock')");
await waitFor(cdp, "sessions and models rendered", `
  document.querySelectorAll('#model-select option').length >= 1 &&
  document.querySelectorAll('#session-list .session-item').length >= 1
`);
const leaked = await cdp.evaluate("document.documentElement.outerHTML");
assert(!leaked.includes(token), "token must not remain in DOM");
assert(!leaked.includes("dummy-web-key"), "provider key must never reach the browser");

if (process.argv[5] === "--settings-only") {
  const {settingsSmoke} = await import("./settings_cdp.mjs");
  await settingsSmoke(cdp,waitFor,process.argv[6]);
  ws.close();
  process.exit(0);
}

if (process.argv[5] === "--council-only") {
  const {councilUiSmoke} = await import("./council_ui_cdp.mjs");
  await councilUiSmoke(cdp, waitFor);
  ws.close();
  process.exit(0);
}

if (process.argv[5] === "--transcript-only") {
  const {transcriptSmoke}=await import("./transcript_cdp.mjs");
  await transcriptSmoke(cdp,waitFor);
  ws.close();
  process.exit(0);
}

// Create a new chat through the UI and send a prompt.
await waitFor(cdp, "initial session selected", "!!document.querySelector('.session-item.active')");
const previous = await cdp.evaluate("document.querySelector('.session-item.active').dataset.id");
await cdp.evaluate("document.getElementById('new-chat').click()");
await waitFor(cdp, "new session opened", `!!document.querySelector('.session-item.active') && document.querySelector('.session-item.active').dataset.id !== ${JSON.stringify(previous)}`);
const sessionId = await cdp.evaluate("document.querySelector('#session-list .session-item.active').dataset.id");
assert(sessionId && sessionId.startsWith("ses-"), "new session id expected");

// Neither client validation nor a rejected Council budget should commit a turn.
await cdp.evaluate(`document.querySelector('#prompt-input').value = 'я'.repeat(16385); document.querySelector('#composer').requestSubmit()`);
await waitFor(cdp, 'oversized UTF-8 draft', `document.querySelector('#feedback').textContent.includes('32 KiB') && document.querySelector('#prompt-input').value.length === 16385 && !document.querySelector('.message.user')`);
await cdp.evaluate(`document.querySelector('#review').click()`);
await waitFor(cdp, 'obsolete Council controls removed', "!document.querySelector('#budget') && !document.querySelector('#resume') && !document.querySelector('.limits')");
const invalidBudget=await fetch(`${baseUrl}/api/v1/sessions/${sessionId}/messages`,{method:"POST",headers:{Authorization:`Bearer ${token}`,"Content-Type":"application/json"},body:JSON.stringify({text:"Check this",mode:"council",budget:"-1"})});
assert(invalidBudget.status===400,"API must still reject invalid Council budgets");
await cdp.evaluate(`document.querySelector('#mode-select').value='write'; document.querySelector('#mode-select').dispatchEvent(new Event('change'))`);

await cdp.evaluate(`(() => {
  const input = document.getElementById('prompt-input');
  input.value = 'Hello browser stream';
  input.dispatchEvent(new Event('input', { bubbles: true }));
  document.getElementById('composer').requestSubmit();
})()`);
await waitFor(cdp, "streamed assistant reply", "[...document.querySelectorAll('.message.assistant .content')].some(e => e.textContent.includes('Mock reply: Hello browser stream'))");
await waitFor(cdp, "generation finished", "document.getElementById('stop-btn').hidden && document.getElementById('send-btn').disabled === false");
await waitFor(cdp, "usage updated without an invented price", "document.getElementById('cost-stat').textContent === 'Cost: — (10 in / 5 out)'");
await waitFor(cdp, "Council restricted to new or Council tasks", `document.querySelector('#mode-select [value=council]').disabled`);
await cdp.evaluate("document.querySelector('#context-open').click()");
await waitFor(cdp, "context breakdown", `document.querySelector('#context-panel').innerText.includes('Input') && document.querySelector('#context-panel').offsetWidth > 0`);
await cdp.evaluate("document.querySelector('#context-open').click()");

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

// Metadata changes use the actual authenticated API; archive is reversible and read-only here.
async function taskAction(id) {
  await cdp.evaluate(`document.querySelector('#task-menu-open').click();document.getElementById(${JSON.stringify(id)}).click()`);
}
await taskAction("task-rename");
await waitFor(cdp, "rename dialog", "document.querySelector('#rename-task').open");
await cdp.evaluate(`document.querySelector('#rename-value').value = 'Desktop review'; document.querySelector('#rename-form').requestSubmit()`);
await waitFor(cdp, "renamed task", "document.querySelector('#session-title').textContent === 'Desktop review' && !document.querySelector('#task-menu-open').disabled");
await taskAction("task-pin");
await waitFor(cdp, "pinned marker", "document.querySelector('.session-item.active .pinned-badge')?.textContent === 'Pinned' && !document.querySelector('#task-menu-open').disabled");
await taskAction("task-archive");
await waitFor(cdp, "archived read-only view", "document.querySelector('#archive-view').getAttribute('aria-pressed') === 'true' && document.querySelector('#send-btn').disabled && !document.querySelector('#task-menu-open').disabled");
await taskAction("task-archive");
await waitFor(cdp, "restored task", "document.querySelector('#archive-view').getAttribute('aria-pressed') === 'false' && !document.querySelector('#send-btn').disabled");

// Lose just the POST acknowledgement AFTER the server accepts the prompt. Recovery
// must read the same task, never call POST /messages twice or silently discard a draft.
await cdp.evaluate(`window.fixturePosts=0;
  window.fixtureFetch=window.fetch.bind(window);
  window.fetch=async (...args) => {
    if (String(args[0]).endsWith('/messages') && args[1]?.method==='POST') {
      window.fixturePosts++; const response=await window.fixtureFetch(...args);
      if (window.fixturePosts === 1 && response.ok) throw new TypeError('fixture: lost response');
      return response;
    }
    return window.fixtureFetch(...args);
  };
  document.querySelector('#prompt-input').value='Delivery audit'; document.querySelector('#composer').requestSubmit();`);
await waitFor(cdp, "unknown delivery guarded", "document.querySelector('#feedback .feedback-action') && document.querySelector('#send-btn').disabled");
await cdp.evaluate("document.querySelector('#feedback .feedback-action').click()");
await waitFor(cdp, "reconnected without replay", "window.fixturePosts === 1 && !document.querySelector('#send-btn').disabled && [...document.querySelectorAll('.message.assistant')].some(e=>e.textContent.includes('Mock reply: Delivery audit'))");
await cdp.evaluate("window.fetch=window.fixtureFetch;delete window.fixtureFetch;");
// Keep drafts scoped to the task; never translate user input when switching languages.
await cdp.evaluate(`document.querySelector('#prompt-input').value = 'New task'; document.querySelector('[data-id="${previous}"].session-item').click()`);
await waitFor(cdp, 'empty draft in previous task', `document.querySelector('.session-item.active').dataset.id === '${previous}' && !document.querySelector('#prompt-input').value`);
await cdp.evaluate(`document.querySelector('[data-id="${sessionId}"].session-item').click()`);
await waitFor(cdp, 'restored draft', `document.querySelector('#prompt-input').value === 'New task'`);
await cdp.evaluate(`document.querySelector('#profile').click()`);
await waitFor(cdp, 'profile menu', `document.querySelector('#settings-open').offsetWidth > 0`);
await cdp.evaluate(`document.querySelector('#settings-open').click()`);
await waitFor(cdp, 'work settings', `document.querySelector('#settings').open && !document.querySelector('[name=default_mode]')`);
await cdp.evaluate(`document.querySelector('#settings-nav [data-page=appearance]').click()`);
await cdp.evaluate(`for (const [key,value] of [['language','ru'],['theme','light']]) { const input = document.querySelector('[name='+key+']'); input.value=value; input.dispatchEvent(new Event('change')); } document.querySelector('#settings-save').click()`);
await waitFor(cdp, 'saved localized settings', `document.documentElement.lang === 'ru' && document.documentElement.dataset.theme === 'light' && !document.querySelector('#settings').open`);
assert(await cdp.evaluate(`document.querySelector('#prompt-input').value === 'New task' && document.querySelector('#new-chat').textContent.includes('Новая задача')`), 'translation must preserve the draft');
await cdp.send('Page.reload');
await waitFor(cdp, 'preferences after reload', `document.querySelector('#app-shell')?.hidden === false && document.documentElement.dataset.theme === 'light' && document.documentElement.lang === 'ru' && document.querySelector('#mode-select').value === 'write' && getComputedStyle(document.documentElement).colorScheme === 'light'`);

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

await cdp.evaluate(`document.querySelector('#settings-open').click(); document.querySelector('#settings-search').value = 'тема'; document.querySelector('#settings-search').dispatchEvent(new Event('input'))`);
await waitFor(cdp, 'mobile appearance search', `document.querySelector('[name=theme]')?.value === 'light' && document.querySelector('#settings').scrollWidth <= document.querySelector('#settings').clientWidth && document.querySelector('#settings-save').getBoundingClientRect().bottom <= innerHeight`);
await cdp.evaluate(`document.querySelector('[name=theme]').value='dim'; document.querySelector('[name=theme]').dispatchEvent(new Event('change')); document.querySelector('#settings-cancel').click()`);
assert(await cdp.evaluate(`document.documentElement.dataset.theme === 'light'`), 'cancel should discard settings');

// An approved read-only device can chat without access to host preferences.
async function post(path, body, admin = true) {
  const headers = {'Content-Type': 'application/json'};
  if (admin) headers.Authorization = `Bearer ${token}`;
  const response = await fetch(`${baseUrl}/api/v1${path}`, {method: 'POST', headers, body: JSON.stringify(body)});
  assert(response.ok, `${path}: ${response.status}`);
  return response.json();
}
const {code} = await post('/devices/pairing', {});
const device = await post('/devices/pair', {code, name: 'Test browser'}, false);
await post(`/devices/${device.device_id}/approve`, {allow_files: false});
await cdp.send('Page.navigate', {url: 'about:blank'});
await cdp.send('Page.navigate', {url: `${baseUrl}/#token=${device.token}`});
await waitFor(cdp, 'device session', `document.querySelector('#app-shell')?.hidden === false && document.querySelector('#profile').hidden && document.querySelector('#fork').hidden && document.querySelector('#mode-select').value === 'plan' && document.querySelector('[value=council]').disabled && document.querySelector('[value=write]').disabled`);
await cdp.evaluate(`document.querySelector('#prompt-input').value='Device chat'; document.querySelector('#composer').requestSubmit()`);
await waitFor(cdp, 'device reply', `document.querySelector('#messages').innerText.includes('Mock reply: Device chat') && document.querySelector('#stop-btn').hidden`);

ws.close();
console.log(`WEB_CDP_OK ${sessionId}`);
