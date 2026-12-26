(function () {
  "use strict";

  const TOKEN_KEY = "accordcode_token";
  const state = {
    token: sessionStorage.getItem(TOKEN_KEY) || "",
    connections: [],
    sessions: [],
    currentSession: null,
    currentMessages: [],
    streaming: false,
    streamAbort: null,
    promptId: null,
    lastEventId: 0,
  };

  const $ = (id) => document.getElementById(id);
  const el = {
    authScreen: $("auth-screen"),
    authForm: $("auth-form"),
    authError: $("auth-error"),
    tokenInput: $("token-input"),
    appShell: $("app-shell"),
    sidebar: $("sidebar"),
    openSidebar: $("open-sidebar"),
    closeSidebar: $("close-sidebar"),
    newChat: $("new-chat"),
    sessionList: $("session-list"),
    connectionSummary: $("connection-summary"),
    logout: $("logout"),
    sessionTitle: $("session-title"),
    sessionMeta: $("session-meta"),
    modelSelect: $("model-select"),
    modeSelect: $("mode-select"),
    messages: $("messages"),
    costStat: $("cost-stat"),
    contextStat: $("context-stat"),
    statusStat: $("status-stat"),
    composer: $("composer"),
    promptInput: $("prompt-input"),
    sendBtn: $("send-btn"),
    stopBtn: $("stop-btn"),
  };

  function escapeHtml(value) {
    return String(value == null ? "" : value)
      .replaceAll("&", "&amp;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;")
      .replaceAll('"', "&quot;")
      .replaceAll("'", "&#039;");
  }

  function renderInline(text) {
    let out = escapeHtml(text);
    out = out.replace(/`([^`]+)`/g, (_, code) => `<code>${code}</code>`);
    out = out.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
    out = out.replace(/(^|[^*])\*([^*]+)\*/g, "$1<em>$2</em>");
    out = out.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>');
    return out;
  }

  function renderMarkdown(source) {
    const text = String(source == null ? "" : source);
    const blocks = [];
    const placeholder = (index) => `@@CODEBLOCK${index}@@`;
    let working = text.replace(/```([^\n`]*)\n([\s\S]*?)```/g, (_, lang, code) => {
      const index = blocks.length;
      blocks.push(`<div class="code-block">${lang.trim() ? `<span class="code-lang">${escapeHtml(lang.trim())}</span>` : ""}<code>${escapeHtml(code.replace(/\n$/, ""))}</code></div>`);
      return placeholder(index);
    });
    const lines = working.split("\n");
    let html = "";
    let inList = false;
    let paragraph = [];
    const flushParagraph = () => {
      if (paragraph.length) {
        html += `<p>${renderInline(paragraph.join("\n")).replaceAll("\n", "<br>")}</p>`;
        paragraph = [];
      }
    };
    const closeList = () => {
      if (inList) { html += "</ul>"; inList = false; }
    };
    for (const line of lines) {
      const codeMatch = line.match(/^@@CODEBLOCK(\d+)@@$/);
      if (codeMatch) {
        flushParagraph(); closeList();
        html += blocks[Number(codeMatch[1])];
        continue;
      }
      const heading = line.match(/^(#{1,3})\s+(.*)$/);
      if (heading) {
        flushParagraph(); closeList();
        const level = heading[1].length;
        html += `<h${level}>${renderInline(heading[2])}</h${level}>`;
        continue;
      }
      const quote = line.match(/^>\s?(.*)$/);
      if (quote) {
        flushParagraph(); closeList();
        html += `<blockquote>${renderInline(quote[1])}</blockquote>`;
        continue;
      }
      const listItem = line.match(/^\s*[-*]\s+(.*)$/);
      if (listItem) {
        flushParagraph();
        if (!inList) { html += "<ul>"; inList = true; }
        html += `<li>${renderInline(listItem[1])}</li>`;
        continue;
      }
      if (line.trim() === "") {
        flushParagraph(); closeList();
        continue;
      }
      closeList();
      paragraph.push(line);
    }
    flushParagraph(); closeList();
    return html;
  }

  function renderDiff(diff) {
    if (!diff) return "";
    const lines = String(diff).split("\n").map((line) => {
      const cls = line.startsWith("+") && !line.startsWith("+++") ? "add" : (line.startsWith("-") && !line.startsWith("---") ? "del" : "");
      return cls ? `<span class="${cls}">${escapeHtml(line)}</span>` : escapeHtml(line);
    });
    return `<div class="diff">${lines.join("\n")}</div>`;
  }

  async function api(path, options = {}) {
    const headers = Object.assign({}, options.headers || {});
    if (state.token) headers.Authorization = `Bearer ${state.token}`;
    if (options.body !== undefined && !headers["Content-Type"]) {
      headers["Content-Type"] = "application/json";
    }
    const response = await fetch(`/api/v1${path}`, {
      method: options.method || "GET",
      headers,
      body: options.body === undefined ? undefined : JSON.stringify(options.body),
      signal: options.signal,
    });
    let data = null;
    const text = await response.text();
    try { data = text ? JSON.parse(text) : null; } catch { data = { raw: text }; }
    if (!response.ok) {
      const message = data && data.error && data.error.message ? data.error.message : `HTTP ${response.status}`;
      const error = new Error(message);
      error.status = response.status;
      throw error;
    }
    return data;
  }

  function showAuth(message) {
    el.authError.textContent = message || "";
    el.authScreen.hidden = false;
    el.appShell.hidden = true;
  }

  function showApp() {
    el.authScreen.hidden = true;
    el.appShell.hidden = false;
  }

  function formatUsd(value) {
    if (value == null) return "—";
    return `$${Number(value).toFixed(4)}`;
  }

  function formatTokens(value) {
    if (value == null) return "—";
    return Number(value).toLocaleString();
  }

  function updateStats(detail) {
    if (!detail) {
      el.costStat.textContent = "Cost: —";
      el.contextStat.textContent = "Context: —";
      return;
    }
    const cost = detail.cost || {};
    el.costStat.textContent = `Cost: ${formatUsd(cost.total_usd)} (${formatTokens(cost.input_tokens)} in / ${formatTokens(cost.output_tokens)} out)`;
    const context = detail.context || {};
    if (context.used_tokens != null) {
      const limit = context.limit_tokens != null ? ` / ${formatTokens(context.limit_tokens)}` : "";
      el.contextStat.textContent = `Context: ${formatTokens(context.used_tokens)}${limit} tokens`;
    } else {
      el.contextStat.textContent = "Context: provider usage unavailable";
    }
  }

  function setBusy(busy) {
    state.streaming = busy;
    el.sendBtn.textContent = busy ? "Sending…" : "Send";
    el.sendBtn.disabled = busy;
    el.stopBtn.hidden = !busy;
    el.statusStat.textContent = busy ? "Generating…" : "Ready";
  }

  function renderSessions() {
    el.sessionList.innerHTML = "";
    if (!state.sessions.length) {
      el.sessionList.innerHTML = '<p class="muted">No sessions yet.</p>';
      return;
    }
    for (const session of state.sessions) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "session-item" + (state.currentSession && state.currentSession.id === session.id ? " active" : "");
      button.dataset.id = session.id;
      const title = session.first_message || session.id;
      button.innerHTML = `<span class="title">${escapeHtml(title)}</span>` +
        `<span class="sub"><span>${escapeHtml(session.model || "")}</span><span>${session.turns} turns · ${formatUsd(session.cost_usd)}</span></span>`;
      button.addEventListener("click", () => {
        el.sidebar.classList.remove("open");
        openSession(session.id);
      });
      el.sessionList.appendChild(button);
    }
  }

  function renderModels() {
    el.modelSelect.innerHTML = "";
    let count = 0;
    for (const connection of state.connections) {
      const group = document.createElement("optgroup");
      group.label = connection.name + (connection.active ? " (active)" : "");
      const models = connection.models && connection.models.length
        ? connection.models.map((m) => m.id)
        : (connection.model_ids || []);
      for (const modelId of models) {
        const option = document.createElement("option");
        option.value = JSON.stringify({ connection_id: connection.id, model: modelId });
        option.textContent = modelId;
        group.appendChild(option);
        count++;
      }
      el.modelSelect.appendChild(group);
    }
    if (!count) {
      const option = document.createElement("option");
      option.value = "";
      option.textContent = "No models configured";
      el.modelSelect.appendChild(option);
    }
    if (state.currentSession) {
      const value = JSON.stringify({ connection_id: state.currentSession.connection_id, model: state.currentSession.model });
      if ([...el.modelSelect.options].some((option) => option.value === value)) {
        el.modelSelect.value = value;
      }
    }
    const active = state.connections.find((c) => c.active) || state.connections[0];
    el.connectionSummary.textContent = active ? `${active.name} · ${active.model_ids[0] || ""}` : "No connection";
  }

  function renderMessages() {
    el.messages.innerHTML = "";
    for (const message of state.currentMessages) {
      appendMessage(message);
    }
    scrollToBottom();
  }

  function appendMessage(message) {
    const wrapper = document.createElement("article");
    wrapper.className = `message ${message.role || "assistant"}`;
    if (message.id) wrapper.dataset.id = message.id;
    const role = document.createElement("div");
    role.className = "role";
    role.textContent = message.role === "user" ? "You" : message.role === "tool" ? `Tool: ${message.name || ""}` : message.role || "Assistant";
    const bubble = document.createElement("div");
    bubble.className = "bubble";
    if (message.role === "user" || message.role === "tool" || message.role === "notice" || message.role === "council") {
      bubble.innerHTML = `<div class="plain">${escapeHtml(message.content || "")}</div>`;
      if (message.diff) bubble.insertAdjacentHTML("beforeend", renderDiff(message.diff));
    } else {
      if (message.reasoning) {
        bubble.insertAdjacentHTML("beforeend", `<details class="thinking"><summary>Thinking</summary><pre>${escapeHtml(message.reasoning)}</pre></details>`);
      }
      bubble.insertAdjacentHTML("beforeend", `<div class="content">${renderMarkdown(message.content || "")}</div>`);
    }
    wrapper.appendChild(role);
    wrapper.appendChild(bubble);
    el.messages.appendChild(wrapper);
    return wrapper;
  }

  function scrollToBottom() {
    el.messages.scrollTop = el.messages.scrollHeight;
  }

  function upsertToolCard(tool) {
    let card = el.messages.querySelector(`[data-tool-id="${CSS.escape(tool.id)}"]`);
    if (!card) {
      const article = document.createElement("article");
      article.className = "message assistant";
      const role = document.createElement("div");
      role.className = "role";
      role.textContent = "Tool";
      const bubble = document.createElement("div");
      bubble.className = "bubble";
      card = document.createElement("div");
      card.className = "tool-card";
      card.dataset.toolId = tool.id;
      card.innerHTML = `<div class="tool-head"><strong>${escapeHtml(tool.name || "tool")}</strong><span class="tool-status"></span></div><div class="tool-body"></div>`;
      bubble.appendChild(card);
      article.appendChild(role);
      article.appendChild(bubble);
      el.messages.appendChild(article);
    }
    const status = card.querySelector(".tool-status");
    const body = card.querySelector(".tool-body");
    status.textContent = tool.status || "running";
    status.className = `tool-status ${tool.status || "running"}`;
    body.innerHTML = "";
    if (tool.description) {
      const p = document.createElement("p");
      p.className = "muted";
      p.textContent = tool.description;
      body.appendChild(p);
    }
    if (tool.input !== undefined && tool.input !== null) {
      const pre = document.createElement("pre");
      pre.textContent = typeof tool.input === "string" ? tool.input : JSON.stringify(tool.input, null, 2);
      body.appendChild(pre);
    }
    if (tool.output != null) {
      const pre = document.createElement("pre");
      pre.textContent = tool.output;
      body.appendChild(pre);
    }
    if (tool.diff) body.insertAdjacentHTML("beforeend", renderDiff(tool.diff));
    if (tool.permission) {
      const box = document.createElement("div");
      box.className = "permission-box";
      box.innerHTML = `<p>${escapeHtml(tool.permission.description || "Allow this action?")}</p>` +
        '<div class="permission-actions">' +
        '<button type="button" class="allow" data-decision="allow">Allow</button>' +
        '<button type="button" class="deny" data-decision="deny">Deny</button>' +
        '<button type="button" data-decision="allow_always">Always allow</button>' +
        '<button type="button" data-decision="deny_always">Always deny</button>' +
        '</div>';
      box.querySelectorAll("button").forEach((button) => {
        button.addEventListener("click", async () => {
          button.disabled = true;
          try {
            await resolvePermission(tool.permission.request_id, button.dataset.decision);
            box.remove();
          } catch (error) {
            button.disabled = false;
            el.statusStat.textContent = `Permission failed: ${error.message}`;
          }
        });
      });
      card.appendChild(box);
    }
    scrollToBottom();
    return card;
  }

  async function resolvePermission(requestId, decision) {
    if (!state.currentSession) return;
    await api(`/sessions/${encodeURIComponent(state.currentSession.id)}/permissions/${encodeURIComponent(requestId)}`, {
      method: "POST",
      body: { decision },
    });
  }

  async function loadModels() {
    const data = await api("/models");
    state.connections = data.connections || [];
    renderModels();
  }

  async function loadSessions() {
    const data = await api("/sessions");
    state.sessions = data.sessions || [];
    renderSessions();
  }

  async function openSession(id) {
    const detail = await api(`/sessions/${encodeURIComponent(id)}`);
    state.currentSession = {
      id: detail.id,
      model: detail.model,
      connection_id: detail.connection_id,
      cwd: detail.cwd,
    };
    state.currentMessages = detail.messages || [];
    el.sessionTitle.textContent = (detail.session && detail.session.first_message) || detail.id;
    el.sessionMeta.textContent = `${detail.cwd || ""} · ${detail.model || ""}`;
    updateStats(detail);
    renderModels();
    renderMessages();
    renderSessions();
    if (detail.running) {
      setBusy(true);
      el.statusStat.textContent = "Generation running…";
    } else {
      setBusy(false);
    }
  }

  async function createSession() {
    const selected = el.modelSelect.value ? JSON.parse(el.modelSelect.value) : null;
    const body = {};
    if (selected) {
      body.connection_id = selected.connection_id;
      body.model = selected.model;
    }
    const created = await api("/sessions", { method: "POST", body });
    await loadSessions();
    await openSession(created.id);
  }

  async function changeModel() {
    if (!state.currentSession || !el.modelSelect.value) return;
    const selected = JSON.parse(el.modelSelect.value);
    try {
      await api(`/sessions/${encodeURIComponent(state.currentSession.id)}/model`, {
        method: "POST",
        body: { connection_id: selected.connection_id, model: selected.model },
      });
      await openSession(state.currentSession.id);
    } catch (error) {
      el.statusStat.textContent = `Model change failed: ${error.message}`;
    }
  }

  function ensureAssistantMessage(promptId) {
    const id = `assistant-${promptId}`;
    let message = state.currentMessages.find((m) => m.id === id);
    if (!message) {
      message = { id, role: "assistant", content: "", reasoning: "" };
      state.currentMessages.push(message);
      appendMessage(message);
    }
    return message;
  }

  function updateAssistantMessage(message) {
    const wrapper = el.messages.querySelector(`[data-id="${CSS.escape(message.id)}"] .bubble`);
    if (!wrapper) return;
    wrapper.innerHTML = "";
    if (message.reasoning) {
      wrapper.insertAdjacentHTML("beforeend", `<details class="thinking" open><summary>Thinking</summary><pre>${escapeHtml(message.reasoning)}</pre></details>`);
    }
    const content = document.createElement("div");
    content.className = "content";
    content.innerHTML = renderMarkdown(message.content || "");
    wrapper.appendChild(content);
    scrollToBottom();
  }

  async function parseSseStream(response, sessionId, onEvent) {
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    let currentId = 0;
    let eventName = "";
    let dataLines = [];
    const dispatch = () => {
      if (!dataLines.length) return;
      const raw = dataLines.join("\n");
      dataLines = [];
      let data;
      try { data = JSON.parse(raw); } catch { data = { type: eventName || "message", raw }; }
      onEvent(currentId, eventName || data.type || "message", data);
      eventName = "";
    };
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      let index;
      while ((index = buffer.indexOf("\n")) !== -1) {
        const line = buffer.slice(0, index).replace(/\r$/, "");
        buffer = buffer.slice(index + 1);
        if (line === "") { dispatch(); continue; }
        if (line.startsWith(":")) continue;
        const colon = line.indexOf(":");
        const field = colon === -1 ? line : line.slice(0, colon);
        const val = colon === -1 ? "" : line.slice(colon + 1).replace(/^ /, "");
        if (field === "id") currentId = Number(val) || currentId;
        else if (field === "event") eventName = val;
        else if (field === "data") dataLines.push(val);
      }
    }
    dispatch();
  }

  async function streamPrompt(sessionId, promptId) {
    let lastId = 0;
    let attempt = 0;
    let finished = false;
    const tools = new Map();
    while (!finished && attempt < 8) {
      attempt++;
      const controller = new AbortController();
      state.streamAbort = controller;
      try {
        const response = await fetch(`/api/v1/sessions/${encodeURIComponent(sessionId)}/events?since=${lastId}`, {
          headers: {
            Authorization: `Bearer ${state.token}`,
            Accept: "text/event-stream",
            "Last-Event-ID": String(lastId),
          },
          signal: controller.signal,
        });
        if (!response.ok || !response.body) throw new Error(`SSE HTTP ${response.status}`);
        await parseSseStream(response, sessionId, (id, name, data) => {
          if (id > lastId) lastId = id;
          handleEvent(sessionId, promptId, name, data, tools, () => { finished = true; });
        });
      } catch (error) {
        if (controller.signal.aborted) break;
        if (finished) break;
        if (attempt >= 8) {
          el.statusStat.textContent = `Stream disconnected: ${error.message}`;
          break;
        }
        await new Promise((resolve) => setTimeout(resolve, 250 * attempt));
      }
      if (finished) break;
      if (lastId === 0) attempt++;
    }
  }

  function handleEvent(sessionId, promptId, name, data, tools, markFinished) {
    const type = data.type || name;
    if (data.prompt_id && promptId && data.prompt_id !== promptId && type !== "finished" && type !== "error") {
      return;
    }
    if (type === "text_delta") {
      const message = ensureAssistantMessage(promptId);
      message.content += data.text || "";
      updateAssistantMessage(message);
    } else if (type === "reasoning_delta") {
      const message = ensureAssistantMessage(promptId);
      message.reasoning += data.text || "";
      updateAssistantMessage(message);
    } else if (type === "tool_start") {
      const tool = { id: data.id, name: data.name, description: data.description, input: data.input, status: "running" };
      tools.set(data.id, tool);
      upsertToolCard(tool);
    } else if (type === "tool_result") {
      const tool = tools.get(data.id) || { id: data.id, name: data.name };
      tool.status = data.is_error ? "error" : "done";
      tool.output = data.output;
      tool.diff = data.diff;
      tools.set(data.id, tool);
      upsertToolCard(tool);
    } else if (type === "permission_request") {
      const key = `perm-${data.request_id}`;
      const tool = { id: key, name: data.tool, description: data.description, status: "pending", permission: data };
      tools.set(key, tool);
      upsertToolCard(tool);
    } else if (type === "notice") {
      if (data.text) state.currentMessages.push({ role: "notice", content: data.text });
      appendMessage({ role: "notice", content: data.text || "" });
    } else if (type === "error") {
      if (data.message) appendMessage({ role: "error", content: data.message });
    } else if (type === "finished") {
      setBusy(false);
      markFinished();
      if (state.streamAbort) state.streamAbort.abort();
      const assistant = state.currentMessages.find((m) => m.id === `assistant-${promptId}`);
      if (assistant) assistant.streaming = false;
      refreshDetail(sessionId);
    }
  }

  async function refreshDetail(sessionId) {
    try {
      const detail = await api(`/sessions/${encodeURIComponent(sessionId)}`);
      updateStats(detail);
      el.sessionMeta.textContent = `${detail.cwd || ""} · ${detail.model || ""}`;
    } catch {}
    loadSessions().catch(() => {});
  }

  async function sendPrompt(event) {
    event.preventDefault();
    const text = el.promptInput.value.trim();
    if (!text || state.streaming) return;
    if (!state.currentSession) {
      try { await createSession(); } catch (error) {
        appendMessage({ role: "error", content: `Cannot create session: ${error.message}` });
        return;
      }
    }
    const sessionId = state.currentSession.id;
    el.promptInput.value = "";
    state.currentMessages.push({ role: "user", content: text });
    appendMessage({ role: "user", content: text });
    scrollToBottom();
    setBusy(true);
    try {
      const started = await api(`/sessions/${encodeURIComponent(sessionId)}/messages`, {
        method: "POST",
        body: { text, mode: el.modeSelect.value },
      });
      state.promptId = started.prompt_id;
      ensureAssistantMessage(started.prompt_id);
      await streamPrompt(sessionId, started.prompt_id);
    } catch (error) {
      setBusy(false);
      appendMessage({ role: "error", content: error.message });
      el.statusStat.textContent = `Error: ${error.message}`;
    }
  }

  async function stopGeneration() {
    if (!state.currentSession) return;
    try {
      await api(`/sessions/${encodeURIComponent(state.currentSession.id)}/cancel`, { method: "POST", body: {} });
      el.statusStat.textContent = "Stopping…";
    } catch (error) {
      el.statusStat.textContent = `Stop failed: ${error.message}`;
    }
  }

  async function boot() {
    showApp();
    try {
      await loadModels();
      await loadSessions();
      if (state.sessions.length) {
        await openSession(state.sessions[0].id);
      } else {
        el.statusStat.textContent = "Create a new chat to begin";
      }
      setBusy(false);
    } catch (error) {
      if (error.status === 401 || error.status === 403) {
        state.token = "";
        sessionStorage.removeItem(TOKEN_KEY);
        showAuth("Token rejected. Enter a valid API token.");
      } else {
        el.statusStat.textContent = `Error: ${error.message}`;
      }
    }
  }

  el.authForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    state.token = el.tokenInput.value.trim();
    if (!state.token) return;
    sessionStorage.setItem(TOKEN_KEY, state.token);
    el.authError.textContent = "";
    await boot();
  });
  el.logout.addEventListener("click", () => {
    if (state.streamAbort) state.streamAbort.abort();
    state.token = "";
    sessionStorage.removeItem(TOKEN_KEY);
    showAuth("");
  });
  el.newChat.addEventListener("click", async () => {
    try { await createSession(); } catch (error) {
      el.statusStat.textContent = `Cannot create session: ${error.message}`;
    }
  });
  el.openSidebar.addEventListener("click", () => el.sidebar.classList.add("open"));
  el.closeSidebar.addEventListener("click", () => el.sidebar.classList.remove("open"));
  el.modelSelect.addEventListener("change", changeModel);
  el.composer.addEventListener("submit", sendPrompt);
  el.stopBtn.addEventListener("click", stopGeneration);
  el.promptInput.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      el.composer.requestSubmit();
    }
  });

  const hashParams = new URLSearchParams(location.hash.replace(/^#/, ""));
  if (hashParams.get("token")) {
    state.token = hashParams.get("token");
    sessionStorage.setItem(TOKEN_KEY, state.token);
    history.replaceState(null, "", location.pathname);
  }

  if (state.token) {
    boot();
  } else {
    showAuth("");
  }

  // Exposed for lightweight Node-based unit checks without a browser.
  if (typeof module !== "undefined" && module.exports) {
    module.exports = { escapeHtml, renderMarkdown, renderDiff };
  }
})();
