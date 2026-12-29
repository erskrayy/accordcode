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
    archivedView: false,
    listRequest: 0,
    disconnected: null,
    expandedProjects: new Map(),
    followOutput: true,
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

  function updateSendButton() {
    const text = el.promptInput.value.trim();
    el.sendBtn.disabled = state.pending || state.streaming || !!state.currentSession?.archived
      || !!state.disconnected || !text || !fitsPrompt(text);
  }

  function updateControls() {
    const task = state.currentSession;
    const locked = state.pending || state.streaming;
    const readOnly = !!task?.archived || !!state.disconnected;
    el.newChat.disabled = locked;
    el.modelSelect.disabled = el.modeSelect.disabled = locked || readOnly;
    updateSendButton();
    el.sendBtn.hidden = state.streaming;
    el.stopBtn.hidden = !state.streaming;
    $("resume").disabled = locked || readOnly || !task;
    $("fork").disabled = locked || !task;
    $("task-menu-open").hidden = !state.admin || !task;
    $("task-menu-open").disabled = locked || !!state.disconnected;
    $("task-pin").textContent = t(task?.pinned ? "Unpin" : "Pin task");
    $("task-archive").textContent = t(task?.archived ? "Restore task" : "Archive task");
    $("archive-view").hidden = !state.admin;
    $("archive-view").title = t(state.archivedView ? "Show active tasks" : "Archived tasks");
    $("archive-view").setAttribute("aria-label", $("archive-view").title);
    const heading = document.querySelector(".folders-title");
    if (heading) heading.textContent = t(state.archivedView ? "Archived tasks" : "Folders");
    $("archive-view").setAttribute("aria-pressed", String(state.archivedView));
    $("archive-view").disabled = locked;
    const at = state.sessions.findIndex(s => s.id === task?.id);
    $("previous").disabled = locked || at < 0 || at >= state.sessions.length - 1;
    $("next").disabled = locked || at <= 0;
  }

  function setBusy(busy) {
    state.streaming = busy;
    updateControls();
    el.statusStat.textContent = t(busy ? "Generating…" : state.currentSession?.archived ? "Archived task" : "Ready");
  }

  function renderSessions() {
    updateControls();
    el.sessionList.innerHTML = "";
    if (!state.sessions.length) {
      el.sessionList.textContent = t(state.archivedView ? "Archive is empty" : "No tasks yet");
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
      group.open = !!query || (state.expandedProjects.get(path) ?? (path === workspace || sessions.some(s => s.id === state.currentSession?.id)));
      group.addEventListener("toggle", () => {
        if (group.isConnected && !$("search").value.trim()) state.expandedProjects.set(path, group.open);
      });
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
      if (session.pinned) {
        const pin = document.createElement("span");
        pin.className = "pinned-badge";
        pin.textContent = t("Pinned");
        button.prepend(pin);
      }
      if (session.id !== state.currentSession?.id && state.drafts.get(session.id)?.text?.trim()) {
        const badge = document.createElement("span");
        badge.className = "draft-badge";
        badge.textContent = t("Draft");
        button.append(badge);
      }
      if (session.id === state.currentSession?.id) button.setAttribute("aria-current", "page");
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
      } else {
        const missing = new Option((state.currentSession.model || t("Model")) + " · " + t("Unavailable"), "", true, true);
        missing.disabled = true;
        el.modelSelect.add(missing);
      }
    }
    if (!state.currentSession) {
      const options = [...el.modelSelect.options];
      const preferred = options.find(o => o.value === previous) || options.find(o => o.parentNode.label?.endsWith("(active)"));
      if (preferred) el.modelSelect.value = preferred.value;
    }
    const selected = el.modelSelect.value && JSON.parse(el.modelSelect.value);
    const active = state.connections.find(c => c.id === selected?.connection_id);
    el.connectionSummary.textContent = active ? `${active.name} · ${selected.model}` : state.currentSession ? [state.currentSession.model, t("Unavailable")].filter(Boolean).join(" · ") : t("No connection");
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
    if (state.followOutput) el.messages.scrollTop = el.messages.scrollHeight;
  }
  el.messages.addEventListener("scroll", () => {
    state.followOutput = el.messages.scrollHeight - el.messages.clientHeight - el.messages.scrollTop <= 48;
  }, {passive: true});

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
      const mcpApproval = ["mcp_call","mcp_list"].includes(tool.name);
      box.innerHTML = `<strong>${escapeHtml(tool.name)}</strong><p>${escapeHtml(tool.permission.description || "Allow this action?")}</p>` +
        '<div class="permission-actions">' +
        '<button type="button" class="allow" data-decision="allow">' + escapeHtml(t(mcpApproval ? 'Allow once' : 'Allow')) + '</button>' +
        '<button type="button" class="deny" autofocus data-decision="deny">' + escapeHtml(t('Deny')) + '</button>' +
        (mcpApproval ? '' : '<button type="button" data-decision="allow_always">Always allow</button>' + '<button type="button" data-decision="deny_always">Always deny</button>') +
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

  async function loadSessions(archived = state.archivedView) {
    const turn = ++state.listRequest;
    const data = await api(archived ? "/sessions?archived=true" : "/sessions");
    if (turn !== state.listRequest) return;
    state.archivedView = archived;
    state.sessions = data.sessions || [];
    renderSessions();
  }

  // Serialize navigation with prompt submission, including creation of the first task.
  async function exclusive(action) {
    if (state.pending || state.streaming) return;
    state.pending = true;
    updateControls();
    try { await action(); }
    catch (error) { reportError(error); }
    finally {
      state.pending = false;
      updateControls();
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

  async function openSession(id, keepComposer = false, verifiedDetail = null) {
    const detail = verifiedDetail || await api(`/sessions/${encodeURIComponent(id)}`);
    const oldId = state.currentSession?.id;
    const recovery = state.disconnected;
    state.disconnected = null;
    $("feedback").replaceChildren();
    if (recovery?.id === id && recovery.delivery && el.promptInput.value === recovery.delivery.original) {
      const users = (detail.messages || []).filter(m => m.role === "user");
      if (users.slice(recovery.delivery.before).some(m => m.content === recovery.delivery.text)) {
        el.promptInput.value = "";
        el.promptInput.oninput();
      }
    }
    if (id !== oldId && !keepComposer) {
      state.drafts.set(oldId || null, {text: el.promptInput.value, budget: $('budget').value, mode: el.modeSelect.value});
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
      name: detail.session?.name || null,
      archived: !!detail.session?.archived,
      pinned: !!detail.session?.pinned,
    };
    state.currentMessages = detail.messages || [];
    el.sessionTitle.textContent = detail.session?.first_message || t("New task");
    el.sessionMeta.textContent = `${detail.cwd || ""} · ${detail.model || ""}`;
    if (id !== oldId) state.expandedProjects.set(detail.cwd, true);
    state.followOutput = true;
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
    await loadSessions(false);
    const scratch = state.drafts.get(null);
    if (!keepComposer && scratch) state.drafts.set(created.id, scratch);
    await openSession(created.id, keepComposer);
    state.drafts.delete(null);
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
    // An incomplete frame at EOF has no committed cursor. The server will replay it.
  }

  // Do not present a disconnected run as stopped: it may still be writing files.
  // Recovery only reads session state. Never replay the POST that starts work.
  function offerReconnect(sessionId, delivery = null) {
    if (!state.token || state.currentSession?.id !== sessionId) return;
    state.disconnected = {id: sessionId, delivery};
    setBusy(false);
    el.statusStat.textContent = t("Disconnected");
    const feedback = $("feedback");
    feedback.textContent = t(delivery ? "Delivery unknown. Check the task before sending again." : "Connection lost. The task may still be running.");
    const retry = document.createElement("button");
    retry.type = "button";
    retry.className = "feedback-action";
    retry.textContent = t("Reconnect");
    retry.onclick = () => exclusive(async () => {
      retry.disabled = true;
      try { await openSession(sessionId); }
      catch (error) { el.statusStat.textContent = error.message; }
      finally { retry.disabled = false; }
    });
    feedback.append(" ", retry);
  }

  async function streamPrompt(sessionId, promptId) {
    let lastId = 0;
    let finished = false;
    const tools = new Map();
    const controller = new AbortController();
    state.streamAbort = controller;
    try {
      for (let attempt = 0; attempt < 5 && !finished; attempt++) {
        if (attempt) {
          el.statusStat.textContent = t("Reconnecting…") + " " + attempt + "/4";
          await new Promise(resolve => setTimeout(resolve, Math.min(3000, 300 * 2 ** (attempt - 1))));
        }
        if (controller.signal.aborted || state.currentSession?.id !== sessionId || !state.token) return;
        try {
          if (attempt) {
            const detail = await api(`/sessions/${encodeURIComponent(sessionId)}`, {signal: controller.signal});
            if (controller.signal.aborted || state.currentSession?.id !== sessionId) return;
            if (detail.running?.prompt_id !== promptId) {
              // The server may have finished or restarted while the browser was offline.
              await openSession(sessionId, false, detail);
              return;
            }
          }
          const response = await fetch(`/api/v1/sessions/${encodeURIComponent(sessionId)}/events?since=${lastId}`, {
            headers: {Authorization: `Bearer ${state.token}`, Accept: "text/event-stream", "Last-Event-ID": String(lastId)},
            signal: controller.signal,
          });
          if (!response.ok || !response.body) {
            if ([401,403,404].includes(response.status)) break;
            continue;
          }
          el.statusStat.textContent = t("Generating…");
          await parseSseStream(response, sessionId, (id, name, data) => {
            if (finished || controller.signal.aborted || state.currentSession?.id !== sessionId || (id > 0 && id <= lastId)) return;
            if (id > 0) lastId = id;
            handleEvent(sessionId, promptId, name, data, tools, () => { finished = true; });
          });
        } catch {
          if (controller.signal.aborted) return;
        }
      }
      if (!finished && !controller.signal.aborted) offerReconnect(sessionId);
    } finally {
      if (state.streamAbort === controller) state.streamAbort = null;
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
      loadWorkspace().catch(()=>{});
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
    if (!text || state.streaming || state.disconnected || state.currentSession?.archived) return;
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
    const before = state.currentMessages.filter(m => m.role === "user").length;
    el.promptInput.readOnly = true;
    try {
      const started = await api(`/sessions/${encodeURIComponent(sessionId)}/messages`, {
        method: "POST",
        body: { text, mode, budget: $("council").hidden ? undefined : $("budget").value.trim() || undefined },
      });
      if (!state.token) return;
      if (state.prefs.scroll_on_send !== false) state.followOutput = true;
      layout(true);
      if (!state.currentMessages.length && !state.currentSession.name) el.sessionTitle.textContent = text.slice(0, 80);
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
      if (error.status == null || error.status >= 500 || error.status === 409) offerReconnect(sessionId, {original, text, before});
      else {
        setBusy(false);
        reportError(error);
      }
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
    const root = document.documentElement;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    root.dataset.theme = prefs.theme === "system" ? mq.matches ? "dark" : "light" : prefs.theme;
    root.dataset.transcriptWidth = prefs.transcript_width || "normal";
    root.dataset.interfaceFont = prefs.interface_font || "system";
    root.dataset.codeFont = prefs.code_font || "system";
    root.dataset.reducedMotion = String(!!prefs.reduced_motion);
    root.dataset.highContrast = String(!!prefs.high_contrast);
    root.style.setProperty("--code-size", `${prefs.code_font_size || 13}px`);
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

  if (typeof window !== "undefined" && window.matchMedia) {
    window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", event => {
      if (state.prefs.theme === "system") document.documentElement.dataset.theme = event.matches ? "dark" : "light";
    });
  }
  async function loadWorkspace() {
    if (!state.admin) return;
    const info = await api("/desktop/workspace");
    state.workspaceInfo = info;
    const folder = $("folder");
    if (folder && info.workspace) { folder.title = info.workspace; folder.textContent = info.workspace.split("/").pop() || "/"; }
    const branch = $("branch-open");
    const panel = $("branch-panel");
    const details = $("branch-details");
    if (!branch || !panel) return;
    branch.hidden = !info.git;
    panel.replaceChildren();
    if (details) { details.textContent = ""; details.hidden = !info.git; }
    if (!info.git) return;
    branch.textContent = info.git.branch;
    branch.title = info.git.branch;
    const label = document.createElement("strong"); label.textContent = info.git.branch;
    const path = document.createElement("p"); path.textContent = info.workspace;
    const summary = document.createElement("p");
    summary.textContent = t(info.git.dirty ? "Uncommitted changes" : "Clean working tree") + (info.git.additions == null || info.git.deletions == null ? "" : " · +" + info.git.additions + " / −" + info.git.deletions);
    if (details) details.textContent = label.textContent + " · " + summary.textContent;
    panel.append(label,path,summary);
    const copy = document.createElement("button"); copy.type="button";copy.textContent=t("Copy branch");
    copy.onclick=async()=>{try{await navigator.clipboard.writeText(info.git.branch);copy.textContent=t("Copied");}catch(error){reportError(error);}};
    const refresh=document.createElement("button");refresh.type="button";refresh.textContent=t("Refresh");
    refresh.onclick=()=>loadWorkspace().catch(reportError);
    panel.append(copy,refresh);
  }
  const loadPreferences = typeof createSettings === 'function' && createSettings(api, applySettings, () => state.connections, loadWorkspace);
  async function boot() {
    try {
      const caller = await api('/devices/me');
      state.admin = caller.role === 'admin';
      state.canWrite = state.admin || caller.file_access;
      $('fork').hidden = $('profile').hidden = !state.admin;
      if ($("plugins-open")) $("plugins-open").hidden = !state.admin;
      if (state.admin) {
        await loadPreferences().catch(reportError);
        loadWorkspace().catch(()=>{});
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
      if (requested && workspace) {
        let detail;
        try { detail = await api(`/sessions/${encodeURIComponent(requested)}`); }
        catch (error) { if (error.status !== 404 && error.status !== 400) throw error; }
        if (detail?.cwd === workspace) {
          if (detail.session?.archived) await loadSessions(true);
          await openSession(requested, false, detail);
        } else {
          setBusy(false);
          reportError(new Error(t('Task unavailable in this folder')));
        }
      } else if (state.sessions.length && !workspace) {
        await openSession(state.sessions[0].id);
      } else {
        setBusy(false);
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
  async function editTask(fields) {
    const id = state.currentSession?.id;
    if (!id || !state.admin || state.disconnected) return;
    const {session} = await api(`/sessions/${encodeURIComponent(id)}`, {method: "PATCH", body: fields});
    Object.assign(state.currentSession, {name: session.name, pinned: session.pinned, archived: session.archived});
    if (state.detail) state.detail.session = session;
    el.sessionTitle.textContent = session.first_message || t("New task");
    $("feedback").textContent = session.archived ? t("Archived. Restore this task to continue.") : "";
    setBusy(false);
    await loadSessions(fields.archived ?? state.archivedView);
  }
  $("archive-view").onclick = () => exclusive(() => loadSessions(!state.archivedView));
  $("task-pin").onclick = () => {
    $("task-menu").hidePopover?.();
    exclusive(() => editTask({pinned: !state.currentSession.pinned}));
  };
  $("task-archive").onclick = () => {
    $("task-menu").hidePopover?.();
    exclusive(() => editTask({archived: !state.currentSession.archived}));
  };
  $("task-rename").onclick = () => {
    $("task-menu").hidePopover?.();
    if (!state.currentSession || !state.admin || state.streaming || state.pending) return;
    const input = $("rename-value");
    input.value = state.currentSession.name ?? el.sessionTitle.textContent;
    $("rename-task").showModal();
    input.select();
  };
  $("rename-cancel").onclick = () => $("rename-task").close();
  $("rename-form").onsubmit = event => {
    event.preventDefault();
    const name = $("rename-value").value.trim() || null;
    $("rename-task").close();
    exclusive(() => editTask({name}));
  };
  $("search").oninput = renderSessions;
  $("search").addEventListener("keydown", event => {
    if (event.isComposing) return;
    if (event.key === "ArrowDown" || event.key === "Enter") {
      const first = el.sessionList.querySelector(".session-item");
      if (!first) return;
      event.preventDefault();
      if (event.key === "Enter") first.click();
      else { first.closest("details").open = true; first.focus(); }
    } else if (event.key === "Escape" && !$("search").value) {
      el.promptInput.focus();
    }
  });
  $("fork").onclick = () => exclusive(async () => {
      const fork = await api(`/sessions/${encodeURIComponent(state.currentSession.id)}/fork`, {method: "POST", body: {}});
      await loadSessions(false);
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
    el.promptInput.placeholder = t(active ? "Type a message" : "Describe a task");
    updateChanges();
  }

  function setMode(mode) {
    if (state.streaming || state.disconnected || state.currentSession?.archived) return;
    el.modeSelect.value = mode;
    showCouncil();
    el.promptInput.focus();
  }
  $("review").onclick = () => setMode("council");
  $("instructions").onclick = () => {
    el.promptInput.value += t("Instructions") + ': ';
    el.promptInput.oninput();
    el.promptInput.focus();
  };
  $("details").onclick = () => el.appShell.classList.toggle("inspecting");
  el.promptInput.oninput = () => {
    el.promptInput.style.height = "auto";
    el.promptInput.style.height = Math.min(180, el.promptInput.scrollHeight) + "px";
    updateSendButton();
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
      if (state.token) { loadModels().catch(reportError); loadWorkspace().catch(()=>{}); }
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
    module.exports = { escapeHtml, renderMarkdown, renderDiff, handleEvent, updateStats, fitsPrompt, parseSseStream };
  }
})();
