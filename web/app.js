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
    admin: false,
    canWrite: false,
    pending: false,
    drafts: new Map(),
    prefs: {default_mode: "write", show_environment: true, send_enter: true},
  };
  const t = text => globalThis.uiText?.(text) ?? text;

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
    state.detail = detail;
    const context = detail?.context || {};
    const known = context.used_tokens != null && context.limit_tokens > 0;
    const percent = known ? Math.round(100 * context.used_tokens / context.limit_tokens) : null;
    if (typeof window !== 'undefined') {
      const button = $("context-open");
      button.firstElementChild.textContent = known ? `${percent}%` : "◷";
      button.title = `${t('Context')}: ${formatTokens(context.used_tokens)} / ${formatTokens(context.limit_tokens)}`;
      const panel = $("context-panel");
      panel.replaceChildren();
      for (const [key, label] of Object.entries({used_tokens: 'Context', limit_tokens: 'Limit', input_tokens: 'Input', output_tokens: 'Output', cached_input_tokens: 'Cached input', message_count: 'Messages', tool_count: 'Tool calls'})) {
        const row = document.createElement('div');
        const value = document.createElement('bdi');
        row.textContent = t(label);
        value.textContent = formatTokens(context[key]);
        row.append(value);
        panel.append(row);
      }
    }
    if (!detail) {
      el.costStat.textContent = `${t('Cost')}: —`;
      el.contextStat.textContent = `${t('Context')}: —`;
      return;
    }
    const cost = detail.cost || {};
    el.costStat.textContent = `${t('Cost')}: ${formatUsd(cost.known ? cost.total_usd : null)} (${formatTokens(cost.input_tokens)} ${t('in')} / ${formatTokens(cost.output_tokens)} ${t('out')})`;
    if (context.used_tokens != null) {
      const limit = context.limit_tokens != null ? ` / ${formatTokens(context.limit_tokens)}` : "";
      el.contextStat.textContent = `${t('Context')}: ${formatTokens(context.used_tokens)}${limit} ${t('tokens')}`;
    } else {
      el.contextStat.textContent = t('Context: provider usage unavailable');
    }
  }

  function setBusy(busy) {
    state.streaming = busy;
    el.newChat.disabled = el.modelSelect.disabled = el.modeSelect.disabled = busy;
    $("resume").disabled = $("fork").disabled = busy || !state.currentSession;
    el.sendBtn.hidden = busy;
    el.sendBtn.disabled = busy;
    el.stopBtn.hidden = !busy;
    el.statusStat.textContent = t(busy ? "Generating…" : "Ready");
  }

  function renderSessions() {
    el.sessionList.innerHTML = "";
    if (!state.sessions.length) {
      el.sessionList.textContent = t("No tasks yet");
      return;
    }
    const query = $("search").value.trim().toLowerCase();
    const projects = new Map();
    for (const session of state.sessions) {
      if (![session.first_message, session.cwd, session.id, session.model].some(field => field?.toLowerCase().includes(query))) continue;
      if (!projects.has(session.cwd)) projects.set(session.cwd, []);
      projects.get(session.cwd).push(session);
    }
    if (!projects.size) el.sessionList.textContent = t("No matches");
    for (const [path, sessions] of projects) {
      const group = document.createElement("details");
      const label = document.createElement("summary");
      label.className = "project";
      label.title = path || "Workspace";
      label.textContent = path?.split("/").pop() || "Workspace";
      group.open = !!query || path === workspace || sessions.some(s => s.id === state.currentSession?.id);
      group.appendChild(label);
      el.sessionList.appendChild(group);
      sessions.forEach(session => renderSession(session, group));
    }
  }

  function renderSession(session, group) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "session-item" + (state.currentSession && state.currentSession.id === session.id ? " active" : "");
      button.dataset.id = session.id;
      button.textContent = session.first_message || t("New task");
      button.title = button.textContent;
      button.addEventListener("click", () => {
        el.sidebar.classList.remove("open");
        navigate(session);
      });
      group.appendChild(button);
  }

  function renderModels() {
    const previous = el.modelSelect.value;
    el.modelSelect.innerHTML = "";
    let count = 0;
    for (const connection of state.connections) {
      const group = document.createElement("optgroup");
      group.label = connection.name + (connection.active ? " (active)" : "");
      const models = new Set([...(connection.model_ids || []), ...(connection.models || []).map(m => m.id)]);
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
      option.textContent = t("No models configured");
      el.modelSelect.appendChild(option);
    }
    if (state.currentSession) {
      const value = JSON.stringify({ connection_id: state.currentSession.connection_id, model: state.currentSession.model });
      if ([...el.modelSelect.options].some((option) => option.value === value)) {
        el.modelSelect.value = value;
      }
    }
    if (!state.currentSession) {
      const options = [...el.modelSelect.options];
      const preferred = options.find(o => o.value === previous) || options.find(o => o.parentNode.label?.endsWith("(active)"));
      if (preferred) el.modelSelect.value = preferred.value;
    }
    const selected = el.modelSelect.value && JSON.parse(el.modelSelect.value);
    const active = state.connections.find(c => c.id === selected?.connection_id);
    el.connectionSummary.textContent = active ? `${active.name} · ${selected.model}` : t("No connection");
    el.modelSelect.title = el.connectionSummary.textContent;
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
        bubble.insertAdjacentHTML("beforeend", `<details class="thinking" ${state.prefs.transcript === 'verbose' ? 'open' : ''}><summary>${t('Thinking')}</summary><pre>${escapeHtml(message.reasoning)}</pre></details>`);
      }
      bubble.insertAdjacentHTML("beforeend", `<div class="content">${renderMarkdown(message.content || "")}</div>`);
    }
    if (message.role === "council") role.textContent = [message.phase, message.council_role, message.status].join(" · ");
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
      card = document.createElement("details");
      card.open = state.prefs.transcript !== "focus" || !!tool.permission;
      card.className = "tool-card";
      card.dataset.toolId = tool.id;
      card.innerHTML = `<summary class="tool-head">▸ <strong>${escapeHtml(tool.name || "tool")}</strong><span class="tool-status"></span></summary><div class="tool-body"></div>`;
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
      const box = document.createElement("dialog");
      box.setAttribute("aria-label", "Tool approval");
      box.className = "permission-box";
      box.innerHTML = `<strong>${escapeHtml(tool.name)}</strong><p>${escapeHtml(tool.permission.description || "Allow this action?")}</p>` +
        '<div class="permission-actions">' +
        '<button type="button" class="allow" data-decision="allow">Allow</button>' +
        '<button type="button" class="deny" autofocus data-decision="deny">Deny</button>' +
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
      box.addEventListener("cancel", event => {
        event.preventDefault();
        box.querySelector(".deny").click();
      });
      box.showModal();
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

  // Serialize navigation with prompt submission, including creation of the first task.
  async function exclusive(action) {
    if (state.pending || state.streaming) return;
    state.pending = true;
    el.newChat.disabled = el.sendBtn.disabled = el.modeSelect.disabled = el.modelSelect.disabled = true;
    try { await action(); }
    catch (error) { reportError(error); }
    finally {
      state.pending = false;
      el.newChat.disabled = el.sendBtn.disabled = el.modeSelect.disabled = el.modelSelect.disabled = state.streaming;
    }
  }

  function navigate(session) {
    if (state.streaming || state.pending) return;
    if (workspace && session.cwd !== workspace && document.body.classList.contains('desktop')) {
      location.href = `accordcode://resume/${encodeURIComponent(session.id)}`;
      return;
    }
    return exclusive(() => openSession(session.id));
  }

  async function openSession(id, keepComposer = false) {
    const detail = await api(`/sessions/${encodeURIComponent(id)}`);
    const oldId = state.currentSession?.id;
    if (id !== oldId && !keepComposer) {
      if (oldId) state.drafts.set(oldId, {text: el.promptInput.value, budget: $('budget').value, mode: el.modeSelect.value});
      const draft = state.drafts.get(id);
      el.promptInput.value = draft?.text || '';
      $('budget').value = draft?.budget || '';
      $('budget').oninput();
      el.promptInput.oninput();
      $('feedback').textContent = '';
    }
    state.currentSession = {
      id: detail.id,
      model: detail.model,
      connection_id: detail.connection_id,
      cwd: detail.cwd,
      council: !!detail.session?.has_council,
    };
    state.currentMessages = detail.messages || [];
    el.sessionTitle.textContent = detail.session?.first_message || t("New task");
    el.sessionMeta.textContent = `${detail.cwd || ""} · ${detail.model || ""}`;
    updateStats(detail);
    renderModels();
    renderMessages();
    layout(state.currentMessages.length > 0, true);
    renderSessions();
    const mode = keepComposer || id === oldId ? el.modeSelect.value : state.drafts.get(id)?.mode;
    el.modeSelect.value = detail.running?.mode || mode || (state.currentSession.council ? "council" : state.prefs.default_mode);
    if (!el.modeSelect.value) el.modeSelect.value = 'plan';
    showCouncil();
    if (detail.running) {
      setBusy(true);
      streamPrompt(id, detail.running.prompt_id);
    } else {
      setBusy(false);
    }
  }

  async function createSession(keepComposer = false) {
    const selected = el.modelSelect.value ? JSON.parse(el.modelSelect.value) : null;
    const body = {};
    if (selected) {
      body.connection_id = selected.connection_id;
      body.model = selected.model;
    }
    const created = await api("/sessions", { method: "POST", body });
    await loadSessions();
    await openSession(created.id, keepComposer);
  }

  async function changeModel() {
    if (!state.currentSession || !el.modelSelect.value) return renderModels();
    const selected = JSON.parse(el.modelSelect.value);
    try {
      await api(`/sessions/${encodeURIComponent(state.currentSession.id)}/model`, {
        method: "POST",
        body: { connection_id: selected.connection_id, model: selected.model },
      });
      await openSession(state.currentSession.id);
    } catch (error) {
      renderModels();
      reportError(error);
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
    const expanded = wrapper.querySelector('.thinking')?.open ?? (state.prefs.transcript !== 'focus');
    wrapper.innerHTML = "";
    if (message.reasoning) {
      wrapper.insertAdjacentHTML("beforeend", `<details class="thinking" ${expanded ? 'open' : ''}><summary>${t('Thinking')}</summary><pre>${escapeHtml(message.reasoning)}</pre></details>`);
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
    if (!finished && state.token) {
      setBusy(false);
      el.statusStat.textContent = "Disconnected · reopen session to reconnect";
    }
  }

  function handleEvent(sessionId, promptId, name, data, tools, markFinished) {
    const type = data.type || name;
    if (data.prompt_id !== promptId) {
      return;
    }
    if (type === "council_start" || type === "council_done") {
      let grid = el.messages.querySelector(`[data-run="${CSS.escape(promptId)}"]`);
      if (!grid) {
        grid = document.createElement("section");
        grid.className = "agents message";
        grid.dataset.run = promptId;
        el.messages.appendChild(grid);
      }
      const key = data.phase + "/" + data.role;
      let panel = grid.querySelector(`[data-agent="${CSS.escape(key)}"]`);
      if (!panel) {
        panel = document.createElement("article");
        panel.dataset.agent = key;
        grid.appendChild(panel);
      }
      panel.toggleAttribute("data-live", type === "council_start");
      const usage = data.metrics;
      const status = data.status || t("Running…");
      panel.innerHTML = `<strong>${escapeHtml(key)}</strong><p>${escapeHtml(data.model || panel.dataset.model)} · ${escapeHtml(status)}</p>
        <div class="plain">${escapeHtml(data.text)}</div>`;
      if (data.model) panel.dataset.model = data.model;
      if (usage) panel.append(`${formatTokens(usage.input_tokens)} in / ${formatTokens(usage.output_tokens)} out · ${formatUsd(usage.cost_usd)}`);
      $("progress").textContent = key + " · " + status;
      scrollToBottom();
    } else if (type === "diff") {
      appendMessage({role: "tool", name: "Changes", diff: data.text});
      updateChanges();
      scrollToBottom();
    } else if (type === "text_delta") {
      const current = el.messages.querySelector(`[data-run="${CSS.escape(promptId)}"] article[data-live] .plain`);
      if (current) {
        current.textContent += data.text || "";
        current.scrollTop = current.scrollHeight;
        return;
      }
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
      updateChanges();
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
      el.messages.querySelectorAll("dialog").forEach(box => box.remove());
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
      if (state.currentSession?.id !== sessionId || state.streaming || !state.token) return;
      updateStats(detail);
      state.currentSession.council = !!detail.session?.has_council;
      syncModes();
      el.sessionMeta.textContent = `${detail.cwd || ""} · ${detail.model || ""}`;
    } catch {}
    loadSessions().catch(() => {});
  }

  async function sendPrompt(event) {
    event.preventDefault();
    return exclusive(submitPrompt);
  }

  const fitsPrompt = text => new TextEncoder().encode(text).length <= 32 * 1024;
  async function submitPrompt() {
    const text = el.promptInput.value.trim();
    if (!text || state.streaming) return;
    if (!fitsPrompt(text)) throw Error(t('The entire prompt must fit in 32 KiB.'));
    const original = el.promptInput.value;
    if (!state.currentSession && !el.modelSelect.value) {
      reportError(new Error("Add an API connection and model in Connections first."));
      return;
    }
    if (!state.currentSession) {
      try {
        await createSession(true);
      } catch (error) {
        reportError(error);
        return;
      }
    }
    const sessionId = state.currentSession.id;
    if (workspace && state.currentSession.cwd !== workspace) {
      reportError(new Error("Open this session’s project before continuing: " + state.currentSession.cwd));
      return;
    }
    $("feedback").textContent = "";
    const mode = el.modeSelect.value;
    el.promptInput.readOnly = true;
    try {
      const started = await api(`/sessions/${encodeURIComponent(sessionId)}/messages`, {
        method: "POST",
        body: { text, mode, budget: $("council").hidden ? undefined : $("budget").value.trim() || undefined },
      });
      if (!state.token) return;
      layout(true);
      if (!state.currentMessages.length) el.sessionTitle.textContent = text.slice(0, 80);
      if (el.promptInput.value === original) el.promptInput.value = "";
      el.promptInput.style.height = "";
      state.currentMessages.push({ role: "user", content: text });
      appendMessage({ role: "user", content: text });
      scrollToBottom();
      state.currentSession.council ||= mode.startsWith('council');
      syncModes();
      setBusy(true);
      streamPrompt(sessionId, started.prompt_id).catch(reportError);
    } catch (error) {
      setBusy(false);
      reportError(error);
    } finally { el.promptInput.readOnly = false; }
  }

  async function stopGeneration() {
    if (!state.currentSession) return;
    try {
      await api(`/sessions/${encodeURIComponent(state.currentSession.id)}/cancel`, { method: "POST", body: {} });
      if (state.streaming) el.statusStat.textContent = t("Stopping…");
    } catch (error) {
      el.statusStat.textContent = `Stop failed: ${error.message}`;
    }
  }

  function applySettings(prefs) {
    const previous = state.prefs;
    state.prefs = prefs;
    document.documentElement.dataset.theme = prefs.theme;
    document.documentElement.dataset.transcript = prefs.transcript;
    document.documentElement.style.setProperty('--size', `${prefs.font_size}px`);
    window.setLanguage(prefs.language);
    if (!state.currentMessages.length && !state.streaming && el.modeSelect.value === previous.default_mode) {
      el.modeSelect.value = prefs.default_mode;
    }
    if (!state.currentMessages.length) el.sessionTitle.textContent = state.detail?.session?.first_message || t('New task');
    if (previous.show_environment !== prefs.show_environment && state.currentMessages.length) {
      el.appShell.classList.toggle('inspecting', prefs.show_environment && window.innerWidth >= 1060);
    }
    if (previous.transcript !== prefs.transcript) {
      el.messages.querySelectorAll('.tool-card, .thinking').forEach(card => {
        if (!card.querySelector('dialog')) card.open = prefs.transcript === 'verbose' || (prefs.transcript === 'normal' && card.classList.contains('tool-card'));
      });
    }
    $('budget').oninput();
    if (!state.streaming) showCouncil();
    updateStats(state.detail);
    updateChanges();
    renderSessions();
    renderModels();
  }

  const loadPreferences = typeof createSettings === 'function' && createSettings(api, applySettings, () => state.connections);
  async function boot() {
    try {
      const caller = await api('/devices/me');
      state.admin = caller.role === 'admin';
      state.canWrite = state.admin || caller.file_access;
      $('fork').hidden = $('profile').hidden = !state.admin;
      if (state.admin) {
        await loadPreferences().catch(reportError);
      } else {
        state.prefs.default_mode = state.canWrite ? 'write' : 'plan';
        el.modeSelect.value = state.prefs.default_mode;
        window.setLanguage('en');
        updateStats(null);
      }
      showCouncil();
      await loadModels();
      await loadSessions();
      const requested = hashParams.get('resume');
      hashParams.delete('resume');
      if (requested && state.sessions.some(s => s.id === requested && s.cwd === workspace)) {
        await openSession(requested);
      } else if (state.sessions.length && !workspace) {
        await openSession(state.sessions[0].id);
      } else {
        setBusy(false);
        if (requested) reportError(new Error(t('Task unavailable in this folder')));
      }
      showApp();
      scrollToBottom();
    } catch (error) {
      if (error.status === 401 || error.status === 403) {
        state.token = "";
        sessionStorage.removeItem(TOKEN_KEY);
        showAuth("Token rejected. Enter a valid API token.");
      } else {
        showAuth(error.message);
      }
    }
  }

  el.authForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    state.token = el.tokenInput.value.trim();
    el.tokenInput.value = '';
    if (!state.token) return;
    sessionStorage.setItem(TOKEN_KEY, state.token);
    el.authError.textContent = "";
    await boot();
  });
  el.logout.addEventListener("click", () => {
    if (state.streamAbort) state.streamAbort.abort();
    state.token = "";
    sessionStorage.removeItem(TOKEN_KEY);
    location.reload();
  });
  el.newChat.addEventListener("click", () => exclusive(() => createSession(!state.currentSession)));
  function openSidebar() {
    el.appShell.classList.remove("collapsed");
    el.sidebar.classList.add("open");
  }
  el.openSidebar.addEventListener("click", openSidebar);
  el.closeSidebar.addEventListener("click", () => {
    el.sidebar.classList.remove("open");
    el.appShell.classList.add("collapsed");
  });
  el.modelSelect.addEventListener("change", () => exclusive(changeModel));
  el.composer.addEventListener("submit", sendPrompt);
  el.stopBtn.addEventListener("click", stopGeneration);
  el.promptInput.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.isComposing && !event.shiftKey && (state.prefs.send_enter || event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      el.composer.requestSubmit();
    }
  });

  function reportError(error) {
    $("feedback").textContent = error.message;
    el.statusStat.textContent = error.message;
  }

  function syncModes() {
    const allowed = state.admin && (!state.currentMessages.length || state.currentSession?.council);
    for (const option of el.modeSelect.options) {
      if (option.value.startsWith('council')) option.disabled = !allowed;
      if (option.value === 'write') option.disabled = !state.canWrite;
    }
    if (el.modeSelect.selectedOptions[0]?.disabled) el.modeSelect.value = state.prefs.default_mode;
    const council = el.modeSelect.value.startsWith('council');
    $('council').hidden = !council;
    $('council-intro').hidden = !council || !!state.currentMessages.length;
    $('review').hidden = council || !allowed;
    $('resume').hidden = !state.currentSession?.council;
    el.appShell.classList.toggle('reviewing', council);
    $('council-hint').textContent = t(el.modeSelect.value === 'council-write' ? 'Review a plan and confirm edits before applying them.' : 'The planner and critic review your task without editing files.');
  }

  function showCouncil() {
    syncModes();
    $("progress").textContent = t("Planner & critic");
  }

  $("budget").oninput = () => {
    const limit = $("budget").value.trim();
    $("advanced").textContent = limit ? t('Limit') + " · " + limit : t('Advanced');
  };
  el.modeSelect.onchange = showCouncil;
  $("resume").onclick = () => {
    if (!el.promptInput.value) el.promptInput.value = t("Continue the previous Council task from the last recorded result.");
    el.promptInput.focus();
  };
  $("search").oninput = renderSessions;
  $("fork").onclick = () => exclusive(async () => {
      const fork = await api(`/sessions/${encodeURIComponent(state.currentSession.id)}/fork`, {method: "POST", body: {}});
      await loadSessions();
      await openSession(fork.id);
  });
  $("attach").onclick = () => $("file").click();
  $("file").onchange = async () => {
    const file = $("file").files[0];
    if (!file) return;
    $("file").value = "";
    try {
      if (file.size > 32768) throw Error(t('The entire prompt must fit in 32 KiB.'));
      const task = state.currentSession;
      const text = new TextDecoder("utf-8", {fatal: true}).decode(await file.arrayBuffer());
      if (task !== state.currentSession || el.promptInput.readOnly) return;
      if (text.includes("\0")) throw Error(t("Attach UTF-8 text only"));
      const combined = el.promptInput.value + "\n\nAttachment: " + file.name + "\n" + text + "\n";
      if (!fitsPrompt(combined.trim())) throw Error(t('The entire prompt must fit in 32 KiB.'));
      el.promptInput.value = combined;
      el.promptInput.oninput();
      el.promptInput.focus();
    } catch (error) { reportError(error); }
  };
  document.addEventListener("keydown", event => {
    if (el.appShell.hidden || document.querySelector('dialog[open], :popover-open')) return;
    if (event.key === 'Escape' && state.streaming && !event.isComposing) return stopGeneration();
    if (!(event.ctrlKey || event.metaKey)) return;
    if (event.key === ',' || event.code === 'Comma') {
      event.preventDefault();
      $('settings-open').click();
    } else if (event.key === "k" || event.code === 'KeyK') {
      event.preventDefault();
      openSidebar();
      $("search").focus();
    } else if (event.key === "n" || (event.code === 'KeyN' && !event.shiftKey)) {
      event.preventDefault();
      el.newChat.click();
    }
  });

  function updateChanges() {
    const diffs = [...el.messages.querySelectorAll(".diff")];
    $("changes").replaceChildren();
    if (!diffs.length) $("changes").textContent = t("No diffs in this task");
    diffs.forEach((diff, i) => {
      const jump = document.createElement("button");
      jump.textContent = t("View diff") + ' ' + (i + 1);
      jump.onclick = () => {
        const panel = diff.closest("details");
        if (panel) panel.open = true;
        diff.scrollIntoView({block: "center"});
      };
      $("changes").appendChild(jump);
    });
  }

  function layout(active, opened = false) {
    el.appShell.classList.toggle("active-chat", active);
    if (opened || !state.currentMessages.length) {
      el.appShell.classList.toggle("inspecting", active && state.prefs.show_environment && window.innerWidth >= 1060);
    }
    el.promptInput.placeholder = t(active ? "Type a message" : "Describe a task or ask a question");
    updateChanges();
  }

  function setMode(mode) {
    if (state.streaming) return;
    el.modeSelect.value = mode;
    showCouncil();
    el.promptInput.focus();
  }
  $("review").onclick = () => setMode("council");
  $("instructions").onclick = () => {
    el.promptInput.value += t("Instructions") + ': ';
    el.promptInput.focus();
  };
  $("details").onclick = () => el.appShell.classList.toggle("inspecting");
  el.promptInput.oninput = () => {
    el.promptInput.style.height = "auto";
    el.promptInput.style.height = Math.min(180, el.promptInput.scrollHeight) + "px";
  };
  for (const [id, delta] of [["previous", 1], ["next", -1]]) {
    $(id).onclick = () => {
      const index = state.sessions.findIndex(s => s.id === state.currentSession?.id);
      const session = state.sessions[index + delta];
      if (session) navigate(session);
    };
  }
  const hashParams = new URLSearchParams(location.hash.replace(/^#/, ""));
  if (hashParams.has("workspace")) sessionStorage.setItem("workspace", hashParams.get("workspace"));
  const workspace = sessionStorage.getItem("workspace");
  if (workspace) {
    $("folder").textContent = workspace.split("/").pop() || "/";
    el.sessionMeta.textContent = workspace;
  }
  if (hashParams.get("desktop") === "1") sessionStorage.setItem("desktop", "1");
  if (sessionStorage.getItem("desktop")) {
    document.querySelector(".nav").hidden = false;
    document.body.classList.add("desktop");
    el.logout.hidden = true;
    window.addEventListener("focus", () => {
      if (state.token) loadModels().catch(reportError);
    });
  }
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
    module.exports = { escapeHtml, renderMarkdown, renderDiff, handleEvent, updateStats, fitsPrompt };
  }
})();
