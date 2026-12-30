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
    currentPrompt: null,
    promptFailure: null,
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

  // Small, dependency-free lexical colorizer for common languages. Every piece
  // of source is HTML-escaped; unsupported languages remain plain text.
  const codeAliases = {py:"python",python:"python",js:"javascript",jsx:"javascript",javascript:"javascript",ts:"javascript",tsx:"javascript",typescript:"javascript",rs:"rust",rust:"rust",sh:"shell",bash:"shell",zsh:"shell",fish:"shell",shell:"shell",json:"json",jsonc:"json",toml:"config",yaml:"config",yml:"config",ini:"config",java:"cstyle",c:"cstyle",cpp:"cstyle",csharp:"cstyle",cs:"cstyle",go:"cstyle",sql:"sql"};
  const extensionLanguages = {py:"python",pyw:"python",js:"js",mjs:"js",cjs:"js",jsx:"jsx",ts:"ts",tsx:"tsx",rs:"rust",sh:"bash",bash:"bash",zsh:"zsh",fish:"shell",json:"json",jsonc:"json",toml:"toml",yaml:"yaml",yml:"yaml",ini:"ini",java:"java",c:"c",h:"c",cpp:"cpp",hpp:"cpp",cs:"cs",go:"go",sql:"sql"};
  const codeWords = {
    python: new Set("and as assert async await break class continue def del elif else except False finally for from global if import in is lambda None nonlocal not or pass raise return True try while with yield match case".split(" ")),
    javascript: new Set("abstract async await break case catch class const continue debugger default delete do else enum export extends false finally for from function if implements import in instanceof interface let new null of private protected public return static super switch this throw true try type typeof undefined var void while with yield".split(" ")),
    rust: new Set("as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while".split(" ")),
    shell: new Set("if then elif else fi for in do done case esac function while until select return break continue local export readonly set unset".split(" ")),
    json: new Set(["true","false","null"]), config: new Set(["true","false","null","yes","no"]),
    cstyle: new Set("abstract auto bool break byte case catch char class const continue default defer do double else enum extends false final finally float for func goto if implements import int interface long new null package private protected public return short static struct switch synchronized this throw true try typedef union unsigned using var virtual void while".split(" ")),
    sql: new Set("select from where join left right inner outer on group by order having limit offset insert into values update set delete create table alter drop as and or not null true false distinct union exists case when then else end".split(" ")),
  };
  const types = new Set("int str bool float list dict set tuple bytes object string number boolean any unknown never void Promise Array Map Set Result Option String Vec Box usize isize u8 u16 u32 u64 i8 i16 i32 i64 f32 f64".split(" "));
  function codeLanguage(path) {
    const name = String(path || "").split(/[\\/]/).pop();
    if (!name) return "";
    if (/^Dockerfile(?:\.|$)/i.test(name)) return "shell";
    return extensionLanguages[name.split(".").pop()?.toLowerCase()] || "";
  }
  function highlightCode(source, language) {
    const text = String(source ?? "");
    const family = codeAliases[String(language || "").trim().toLowerCase().split(/\s+/)[0]];
    if (!family || text.length > 80000) return escapeHtml(text);
    const comments = ["python","shell","config"].includes(family) ? String.raw`#[^\n]*` : family === "sql" ? String.raw`--[^\n]*|/\*[\s\S]*?\*/` : family === "json" ? "" : String.raw`//[^\n]*|/\*[\s\S]*?\*/`;
    const pattern = new RegExp((comments ? `(?:${comments})|` : "") + String.raw`(?:"""[\s\S]*?"""|'''[\s\S]*?'''|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|` + "`(?:\\\\.|[^`\\\\])*`" + String.raw`)|\b(?:0x[\da-fA-F]+|\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)\b|\b[A-Za-z_$][\w$]*\b`, "g");
    let output = "", offset = 0;
    for (const match of text.matchAll(pattern)) {
      const token = match[0], start = match.index;
      output += escapeHtml(text.slice(offset, start));
      offset = start + token.length;
      let kind = "";
      if (comments && (token.startsWith("//") || token.startsWith("/*") || token.startsWith("#") || (family === "sql" && token.startsWith("--")))) kind = "comment";
      else if (/^["'`]/.test(token)) kind = (family === "json" || family === "config") && /^\s*[:=]/.test(text.slice(offset, offset+30)) ? "property" : "string";
      else if (/^\d/.test(token)) kind = "number";
      else if (codeWords[family].has(family === "sql" ? token.toLowerCase() : token)) kind = "keyword";
      else if (types.has(token)) kind = "type";
      else if (/^\s*\(/.test(text.slice(offset, offset+30))) kind = "function";
      output += kind ? `<span class="syn-${kind}">${escapeHtml(token)}</span>` : escapeHtml(token);
    }
    return output + escapeHtml(text.slice(offset));
  }
  function renderCodeBlock(code, language, label = "") {
    const title = label || String(language || "").trim();
    return `<div class="code-block">${title ? `<div class="code-lang">${escapeHtml(title)}</div>` : ""}<pre class="code-text"><code>${highlightCode(String(code ?? "").replace(/\n$/, ""), language)}</code></pre></div>`;
  }
  function renderToolDescription(description, includeDiff = true) {
    let text = String(description || "");
    const split = text.search(/(?:^|\n)--- [^\n]+\n\+\+\+ /);
    if (split >= 0) {
      const summary = text.slice(0, split).trim();
      const diff = text.slice(split).replace(/^\n/, "");
      return `${summary ? `<p class="tool-description">${escapeHtml(summary)}</p>` : ""}${includeDiff ? renderDiff(diff) : ""}`;
    }
    return `<p class="tool-description">${escapeHtml(text)}</p>`;
  }
  function renderToolInput(tool) {
    const input = tool.input;
    if (input == null) return "";
    if (typeof input === "string") return renderCodeBlock(input, "", "Input");
    const json = JSON.stringify(input, null, 2);
    if (typeof input === "object" && (typeof input.content === "string" || typeof input.command === "string")) {
      const command = typeof input.command === "string";
      const content = command ? input.command : input.content;
      const path = typeof input.path === "string" ? input.path : "";
      const code = command ? renderCodeBlock(content,"shell","Command") : !tool.diff ? renderCodeBlock(content,codeLanguage(path),path || "File content") : "";
      return `${code}<details class="tool-input-details"><summary>${escapeHtml(t("Input"))}</summary>${renderCodeBlock(json,"json")}</details>`;
    }
    return renderCodeBlock(json,"json","Input");
  }

  function responseStatsText(metric) {
    if (!metric) return "";
    const fields = [];
    if (!metric.estimated && Number.isFinite(metric.text_tokens_per_second) && metric.text_tokens_per_second > 0)
      fields.push(metric.text_tokens_per_second.toFixed(1) + " " + t("output tok/s"));
    if (Number.isFinite(metric.observed_ttft_ms) && metric.observed_ttft_ms >= 0)
      fields.push("TTFT " + (metric.observed_ttft_ms / 1000).toFixed(2) + "s");
    return fields.join(" · ");
  }
  function decorateThinking(details, metric = null, liveRate = null) {
    const summary = details?.querySelector("summary");
    if (!summary) return;
    let title = summary.querySelector(".thinking-title");
    if (!title) {
      title = document.createElement("span");
      title.className = "thinking-title";
      summary.replaceChildren(title);
    }
    title.textContent = t("Thinking");
    let rate = summary.querySelector(".thinking-rate");
    if (!rate) {
      rate = document.createElement("span");
      rate.className = "thinking-rate";
      summary.append(rate);
    }
    const velocity = Number.isFinite(liveRate) ? liveRate : metric?.reasoning_chars_per_second;
    rate.textContent = Number.isFinite(velocity) && velocity > 0 ? velocity.toFixed(1) + " " + t("chars/s") : "";
    rate.title = t("Observed reasoning character rate from the streamed text, not a token estimate.");
  }
  function appendResponseStats(container, metric) {
    if (!container) return;
    let stats = container.querySelector(".response-stats");
    const label = responseStatsText(metric);
    if (!label) { stats?.remove(); return; }
    if (!stats) {
      stats = document.createElement("div");
      stats.className = "response-stats";
      container.append(stats);
    }
    stats.textContent = label;
    stats.title = t("Provider-reported output usage and observed first-token latency. No estimated token rates.");
  }


  function renderMarkdown(source) {
    const text = String(source == null ? "" : source);
    const blocks = [];
    const placeholder = (index) => `@@CODEBLOCK${index}@@`;
    let working = text.replace(/```([^\n`]*)\n([\s\S]*?)```/g, (_, lang, code) => {
      const index = blocks.length;
      blocks.push(renderCodeBlock(code, lang.trim()));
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
    let lang = "";
    const lines = String(diff).split("\n").map((line) => {
      const file = line.match(/^(?:---|\+\+\+) (?:[ab]\/)?([^\t]+)(?:\t.*)?$/);
      if (file) { lang = codeLanguage(file[1]) || lang; return `<div class="diff-line diff-meta">${escapeHtml(line)}</div>`; }
      if (line.startsWith("@@")) return `<div class="diff-line diff-hunk">${escapeHtml(line)}</div>`;
      const kind = line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : "";
      const lead = kind ? `<span class="diff-sign">${escapeHtml(line[0])}</span>` : "";
      const content = kind ? highlightCode(line.slice(1),lang) : escapeHtml(line);
      return `<div class="diff-line ${kind}">${lead}${content || "&nbsp;"}</div>`;
    });
    return `<div class="diff">${lines.join("")}</div>`;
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
      $("context-percent").textContent = known ? `${percent}%` : "—";
      $("context-ring-fill").setAttribute('stroke-dasharray', `${known ? Math.max(0, Math.min(100, percent)) : 0} 100`);
      button.dataset.known = String(known);
      button.title = `${t('Context')}: ${formatTokens(context.used_tokens)} / ${formatTokens(context.limit_tokens)}`;
      const panel = $("context-panel");
      panel.replaceChildren();
      const heading = document.createElement('header');
      heading.className = 'context-heading';
      heading.textContent = t('Context');
      const total = document.createElement('bdi');
      total.textContent = `${formatTokens(context.used_tokens)} / ${formatTokens(context.limit_tokens)}`;
      heading.append(total);
      panel.append(heading);
      if (known) {
        const gauge = document.createElement('div');
        gauge.className = 'context-gauge';
        gauge.setAttribute('role', 'meter');
        gauge.setAttribute('aria-label', t('Context'));
        gauge.setAttribute('aria-valuemin', '0');
        gauge.setAttribute('aria-valuemax', '100');
        gauge.setAttribute('aria-valuenow', String(Math.max(0, Math.min(100, percent))));
        gauge.setAttribute('aria-valuetext', `${percent}%`);
        const fill = document.createElement('span');
        fill.style.width = `${Math.max(0, Math.min(100, percent))}%`;
        gauge.append(fill);
        panel.append(gauge);
      } else {
        const note = document.createElement('p');
        note.className = 'context-note';
        note.textContent = t('Context: provider usage unavailable');
        panel.append(note);
      }
      for (const [key, label] of Object.entries({input_tokens: 'Input', output_tokens: 'Output', cached_input_tokens: 'Cached input', message_count: 'Messages', tool_count: 'Tool calls'})) {
        const row = document.createElement('div');
        row.className = 'context-row' + (key === 'message_count' ? ' context-group-start' : '');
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
      || !!state.disconnected || (!!state.currentSession?.council && !state.admin) || !text || !fitsPrompt(text);
  }

  function updateControls() {
    const task = state.currentSession;
    const locked = state.pending || state.streaming;
    const readOnly = !!task?.archived || !!state.disconnected || (!!task?.council && !state.admin);
    el.newChat.disabled = locked;
    el.modelSelect.disabled = el.modeSelect.disabled = locked || readOnly;
    updateSendButton();
    if (locked || readOnly) hideSlash();
    el.sendBtn.hidden = state.streaming;
    el.stopBtn.hidden = !state.streaming;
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
    $("council").hidden = !busy || !el.modeSelect.value.startsWith("council");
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

  const councilRoles = [
    ["planner", "Planner", "Plan the work"],
    ["critic", "Critic", "Challenge the plan"],
    ["implementer", "Implementer", "Apply approved changes"],
    ["reviewer", "Reviewer", "Check the implementation"],
  ];
  const councilRole = role => role === "fixer" ? "implementer" : role;
  function councilGrid(key, mode, history = false) {
    let grid = el.messages.querySelector(`[data-run="${CSS.escape(key)}"]`);
    if (grid) return grid;
    grid = document.createElement("section");
    grid.className = "message council-run";
    grid.dataset.run = key;
    grid.dataset.mode = mode || "";
    const header = document.createElement("header");
    header.className = "council-run-title";
    const name = document.createElement("strong");
    name.textContent = t("Council");
    const status = document.createElement("span");
    status.className = "council-run-status";
    status.textContent = history ? t("Saved run") : t("Waiting");
    const report = document.createElement("details");
    report.className = "council-report";
    report.hidden = true;
    const reportTitle = document.createElement("summary");
    reportTitle.textContent = t("Council report");
    const reportText = document.createElement("pre");
    report.append(reportTitle, reportText);
    header.append(name, status, report);
    grid.append(header);
    const cards = document.createElement("section");
    cards.className = "agents council-grid";
    for (const [role,title,description] of councilRoles) {
      const panel = document.createElement("article");
      panel.className = "council-agent";
      panel.dataset.role = role;
      const head = document.createElement("header");
      head.className = "council-agent-head";
      const strong = document.createElement("strong"); strong.textContent = t(title);
      const badge = document.createElement("span");
      badge.className = "council-agent-status";
      head.append(strong,badge);
      const model = document.createElement("p");
      model.className = "council-model";
      model.textContent = t(description);
      const metrics = document.createElement("p");
      metrics.className = "council-metrics";
      const phases = document.createElement("section");
      phases.className = "council-phases";
      panel.append(head,model,metrics,phases);
      setCouncilStatus(panel, history || (mode === "council" && ["implementer","reviewer"].includes(role)) ? "skipped" : "waiting");
      cards.append(panel);
    }
    grid.append(cards);
    el.messages.append(grid);
    return grid;
  }
  function setCouncilStatus(panel, status) {
    panel.dataset.status = status;
    panel.toggleAttribute("data-live", status === "running");
    panel.querySelector(".council-agent-status").textContent = t(({running:"Running…", completed:"Completed", cancelled:"Cancelled", failed:"Failed", skipped:"Not run", waiting:"Waiting", unknown:"Status unavailable"})[status] || status);
  }
  function councilMetrics(metric) {
    if (!metric) return "";
    const fields = [];
    const timing = responseStatsText(metric);
    if (timing) fields.push(timing);
    if (Number.isFinite(metric.input_tokens) && Number.isFinite(metric.output_tokens)) fields.push((metric.estimated?"≈":"")+formatTokens(metric.input_tokens)+" "+t("in")+" / "+formatTokens(metric.output_tokens)+" "+t("out"));
    if (Number.isFinite(metric.cost_usd)) fields.push(formatUsd(metric.cost_usd));
    return fields.join(" · ");
  }

  // Planner answers use a documented JSON contract. Decode a complete object
  // even if the model wrapped it in fences or prose. Text is rendered as text,
  // not as a second copy or executable markup.
  function councilPlan(text) {
    const source = String(text || "");
    const keys = ["steps", "files_to_touch", "risks"];
    // Bounded attempts/size avoid pathological brace-heavy model responses.
    const scan = source.slice(0, 100000);
    let attempts = 0;
    for (let start = scan.indexOf("{"); start >= 0 && attempts++ < 128; start = scan.indexOf("{", start+1)) {
      let depth=0, quote=false, escaped=false;
      for (let end=start; end<scan.length; end++) {
        const c=scan[end];
        if (quote) {
          if (escaped) escaped=false;
          else if (c==="\\") escaped=true;
          else if (c==='"') quote=false;
        } else if (c==='"') quote=true;
        else if (c==="{") depth++;
        else if (c==="}" && --depth===0) {
          try {
            const plan=JSON.parse(scan.slice(start,end+1));
            if (keys.some(key=>Array.isArray(plan[key])) && keys.every(key=>plan[key]===undefined || (Array.isArray(plan[key]) && plan[key].every(x=>typeof x==="string")))) return plan;
          } catch {}
          break;
        }
      }
    }
    return null;
  }
  function renderCouncilAnswer(phase, text) {
    const answer=phase._answer;
    const plan=phase.closest(".council-agent")?.dataset.role==="planner" ? councilPlan(text) : null;
    answer.replaceChildren();
    if (!plan) { answer.innerHTML=renderMarkdown(text); return; }
    for (const [key,label] of [["steps","Steps"],["files_to_touch","Files to touch"],["risks","Risks"]]) {
      if (!plan[key]?.length) continue;
      const heading=document.createElement("h4"); heading.textContent=t(label);
      const list=document.createElement(key==="steps"?"ol":"ul");
      for (const item of plan[key]) {
        const row=document.createElement("li");
        if (key==="files_to_touch") {
          const path=document.createElement("code"); path.textContent=item; row.append(path);
        } else row.textContent=item;
        list.append(row);
      }
      answer.append(heading,list);
    }
  }
  function councilPhase(grid, data, starting = false) {
    const panel = [...grid.querySelectorAll("[data-role]")].find(p => p.dataset.role === councilRole(data.role));
    if (!panel) return null;
    const key = data.phase + "/" + data.role;
    let phase = [...panel.querySelectorAll("[data-agent]")].find(p=>p.dataset.agent===key);
    if (!phase) {
      phase=document.createElement("details");
      phase.className="council-phase";
      phase.dataset.agent=key;
      const heading=document.createElement("summary");
      const answer=document.createElement("div");
      answer.className="council-answer bubble";
      phase._answer=answer;
      const thinking=document.createElement("details");
      thinking.className="thinking council-thinking";
      const title=document.createElement("summary");title.textContent=t("Thinking");
      const raw=document.createElement("pre");
      thinking.append(title,raw);
      thinking.hidden=true;
      const toolBox=document.createElement("section");toolBox.className="council-tools";
      phase.append(heading,answer,thinking,toolBox);
      panel.querySelector(".council-phases").append(phase);
    }
    const title=t(({planner:"Planner",critic:"Critic",implementer:"Implementer",reviewer:"Reviewer",revision:"Revision",fix:"Fix"})[data.phase] || data.phase);
    if (starting) {
      for (const previous of grid.querySelectorAll(".council-phase[data-active]")) {
        previous.removeAttribute("data-active");
        const former=previous.closest(".council-agent");
        if (former!==panel&&former.dataset.status==="running") setCouncilStatus(former,"unknown");
      }
      // Revision/fix belongs to the same card; keep earlier work accessible
      // but folded. A replayed start resets only its own phase.
      panel.querySelectorAll(".council-phase").forEach(p=>p.open=false);
      const formerResult=grid.querySelector(".council-result");
      if (formerResult) {
        for (const old of grid.querySelectorAll(".council-phase")) {
          if (old._answer && !old.contains(old._answer)) old.insertBefore(old._answer, old.querySelector(".council-thinking"));
        }
        formerResult.remove();
      }
      phase._answer.replaceChildren();
      phase.querySelector(".council-thinking pre").textContent="";
      phase.querySelector(".council-thinking").hidden=true;
      phase.querySelector(".council-thinking").open=false;
      phase.querySelector(".council-tools").replaceChildren();
      phase._text="";
      phase._reasoning="";
      phase._metric=null;
      phase._elapsed=null;
      phase._status="running";
      panel.querySelector(".council-metrics").textContent="";
      setCouncilStatus(panel,"running");
      phase.setAttribute("data-active","");
      grid.querySelector(".council-run-status").textContent=title+" · "+t("Running…");
    } else {
      phase.removeAttribute("data-active");
      phase._status=data.status||"completed";
      // An old replayed phase must not clear the role's real current phase.
      const active = panel.querySelector("[data-active]");
      if (!active) setCouncilStatus(panel,phase._status);
      phase._text=data.text ?? phase._text ?? "";
      phase._reasoning=data.reasoning ?? phase._reasoning ?? "";
      phase._metric=data.metrics || phase._metric || null;
      renderCouncilAnswer(phase, phase._text);
      phase.querySelector(".council-thinking pre").textContent=phase._reasoning;
      phase.querySelector(".council-thinking").hidden=!phase._reasoning;
      decorateThinking(phase.querySelector(".council-thinking"), phase._metric);
      if (!active) {
        panel.querySelector(".council-metrics").textContent=[Number.isFinite(data.elapsed_ms)?t("Elapsed")+ " "+(data.elapsed_ms/1000).toFixed(1)+"s":"",councilMetrics(phase._metric)].filter(Boolean).join(" · ");
        panel.querySelector(".council-metrics").title=t("Timing and rate from the latest reported model response; elapsed from the phase when available.");
      }
      if (!grid.querySelector("[data-active]") && !grid.dataset.run.startsWith("saved-")) grid.querySelector(".council-run-status").textContent=title+" · "+panel.querySelector(".council-agent-status").textContent;
      if (Array.isArray(data.tools) && !phase.querySelector(".council-tools").children.length) {
        for (const tool of data.tools) {
          const details=document.createElement("details");details.className="council-saved-tool";
          const title=document.createElement("summary");title.textContent=(tool.is_error?"! ":"")+tool.name;
          const result=document.createElement("pre");result.textContent=tool.output || tool.description || "";
          details.append(title,result);phase.querySelector(".council-tools").append(details);
        }
      }
    }
    phase.querySelector("summary").textContent=title;
    if (data.model || data.metrics?.model) panel.querySelector(".council-model").textContent=data.model || data.metrics.model;
    return phase;
  }
  function activeCouncilPhase(promptId) {
    return el.messages.querySelector(`[data-run="${CSS.escape(promptId)}"] [data-active]`);
  }
  function councilDelta(phase, kind, delta, liveRate = null) {
    if (kind==="reasoning_delta") {
      phase._reasoning=(phase._reasoning||"")+delta;
      const thinking=phase.querySelector(".council-thinking");
      thinking.hidden=false;
      thinking.querySelector("pre").textContent=phase._reasoning;
      decorateThinking(thinking, null, liveRate);
    } else {
      phase._text=(phase._text||"")+delta;
      phase._answer.textContent=phase._text;
    }
  }
  function councilResult(grid) {
    const latest=role=>[...grid.querySelectorAll(`[data-role="${role}"] .council-phase`)].filter(phase=>phase._text?.trim()).at(-1);
    const implementer=latest("implementer"), planner=latest("planner");
    const primary=implementer||planner;
    if (!primary) return;
    // Move, rather than copy, the chosen response out of its role details.
    // Reviewer and critic outputs stay in their own cards exactly once.
    let result=grid.querySelector(".council-result");
    if (!result) {
      result=document.createElement("section"); result.className="council-result";
      const heading=document.createElement("h3");
      result.append(heading);
      grid.append(result);
    }
    const oldAnswer=result.querySelector(".council-answer");
    if (oldAnswer && oldAnswer!==primary._answer) {
      const owner=[...grid.querySelectorAll(".council-phase")].find(phase=>phase._answer===oldAnswer);
      if (owner) owner.insertBefore(oldAnswer,owner.querySelector(".council-thinking"));
      else oldAnswer.remove();
    }
    primary.open=false;
    primary.classList.add("council-final-phase");
    result.querySelector("h3").textContent=t(primary._status!=="completed"?"Partial output":implementer?"Implementation result":"Planning result");
    result.append(primary._answer);
  }
  function finishCouncil(grid, data) {
    const label=grid.querySelector(".council-run-status");
    label.textContent=t(data.interrupted?"Cancelled":data.ok?"Completed":"Stopped");
    for (const panel of grid.querySelectorAll(".council-agent")) {
      if (panel.dataset.status==="waiting") setCouncilStatus(panel,"skipped");
      if (panel.dataset.status==="running") setCouncilStatus(panel,data.interrupted?"cancelled":"failed");
    }
    grid.querySelectorAll("[data-active]").forEach(e=>{
      e.removeAttribute("data-active");
      e._status=data.interrupted?"cancelled":"failed";
      if (e._text) renderCouncilAnswer(e,e._text);
    });
    councilResult(grid);
    if (data.text) {
      const report=grid.querySelector(".council-report");
      report.querySelector("pre").textContent=data.text;
      report.hidden=false;
    }
  }
  // Each ordinary user turn owns one reasoning block, an ordered action list,
  // and a single answer slot at the end. Provider response indexes identify
  // completed iterations exactly, including SSE replay against saved history.
  const turnViews = new Map();
  function turnView(key) {
    let view=turnViews.get(key);
    if (view) return view;
    const root=document.createElement("section");
    root.className="turn-response";root.dataset.turnKey=key;
    const thinking=document.createElement("details");
    thinking.className="thinking turn-thinking";thinking.hidden=true;
    thinking.open=state.prefs.transcript==="verbose";
    const heading=document.createElement("summary");heading.textContent=t("Thinking");
    const reasoning=document.createElement("pre");
    thinking.append(heading,reasoning);
    const actions=document.createElement("section");actions.className="turn-actions";
    const answer=document.createElement("article");answer.className="message assistant turn-answer";answer.hidden=true;
    const bubble=document.createElement("div");bubble.className="bubble";
    const content=document.createElement("div");content.className="content";
    bubble.append(content);answer.append(bubble);
    root.append(thinking,actions,answer);el.messages.append(root);
    view={root,thinking,reasoning,actions,answer,content,parts:new Map(),calls:new Map(),next:0,metrics:null,notes:new Map()};
    turnViews.set(key,view);
    return view;
  }
  function responsePart(view,index) {
    if (!Number.isSafeInteger(index)||index<0) index=view.next;
    if (!view.parts.has(index)) view.parts.set(index,{index,text:"",reasoning:"",complete:false,action:false});
    return view.parts.get(index);
  }
  function renderTurn(view,liveRate=null) {
    const parts=[...view.parts.values()].sort((a,b)=>a.index-b.index);
    const reason=parts.map(part=>part.reasoning).filter(Boolean).join("\n\n");
    view.reasoningText=reason;
    view.reasoning.textContent=reason;view.thinking.hidden=!reason;
    if (typeof decorateThinking==="function") decorateThinking(view.thinking,view.metrics,liveRate);
    const last=parts.at(-1);
    const final=last&&!last.action?last.text:"";
    view.content.innerHTML=renderMarkdown(final);
    view.answer.hidden=!final;
    view.answer.toggleAttribute("data-partial",!!last?.interrupted);
    if (last?.interrupted&&final) view.answer.setAttribute("aria-label",t("Partial output"));
    else view.answer.removeAttribute("aria-label");
    if(typeof appendResponseStats==="function") {
      view.answer.querySelector(".response-stats")?.remove();
      if(final&&last?.metrics) appendResponseStats(view.answer,last.metrics);
    }
    scrollToBottom();
  }
  function workNote(view,part) {
    if (!part.text||view.notes.has(part.index)) return;
    const note=document.createElement("details");note.className="turn-work-note";
    const title=document.createElement("summary");title.textContent=t("Working update");
    const content=document.createElement("div");content.className="content";content.innerHTML=renderMarkdown(part.text);
    note.append(title,content);view.actions.append(note);view.notes.set(part.index,note);
  }
  function savedAssistant(view,message) {
    const part=responsePart(view,view.next++);
    part.text=message.content||"";part.reasoning=message.reasoning||"";
    part.complete=true;part.interrupted=!!message.interrupted;part.metrics=message.metrics;
    if(message.metrics)view.metrics=message.metrics;
    const calls=message.tool_calls||[];
    part.action=calls.length>0;
    if(part.action) workNote(view,part);
    for(const call of calls) {
      if(!call.id)continue;
      const key=part.index+":"+call.id;
      const tool={id:call.id,key,name:call.name,input:call.input,status:"unconfirmed"};
      view.calls.set(key,tool);upsertToolCard(tool,view.actions);
    }
  }
  function savedTool(view,message) {
    // ID is preserved in session events, including old on-disk logs. Do not
    // infer identity from tool names if an older API omitted it.
    const id=message.id||"unmatched-result-"+view.calls.size;
    const key=Math.max(0,view.next-1)+":"+id;
    const tool=view.calls.get(key)||{id,key,name:message.name};
    Object.assign(tool,{status:message.is_error?"error":"done",output:message.content,diff:message.diff,duration_ms:message.duration_ms});
    view.calls.set(key,tool);upsertToolCard(tool,view.actions);
  }
  function renderMessages(running = null, turn = null) {
    promptNavTarget = null;
    el.messages.innerHTML = "";
    turnViews.clear();
    const councilTurns=new Set(state.currentMessages.filter(m=>m.role==="council").map(m=>m.turn));
    for (const message of state.currentMessages) {
      if (message.role==="council") {
        // Hydrate completed phases even if an old event fell outside the replay
        // window. A replayed PhaseStart resets only that phase and its tools.
        const active=running?.mode?.startsWith("council") && message.turn===turn;
        const grid=councilGrid(active?running.prompt_id:"saved-"+message.turn,active?running.mode:null,!active);
        councilPhase(grid,{role:message.council_role,phase:message.phase,status:message.status,text:message.content,reasoning:message.reasoning,metrics:message.metrics,tools:message.tools});
      } else if (message.role==="assistant" && !councilTurns.has(message.turn)) {
        const view=turnView(running&&!running.mode?.startsWith("council")&&message.turn===turn?running.prompt_id:"saved-"+message.turn);
        savedAssistant(view,message);
      } else if(message.role==="tool"&&!councilTurns.has(message.turn)) {
        const view=turnView(running&&!running.mode?.startsWith("council")&&message.turn===turn?running.prompt_id:"saved-"+message.turn);
        savedTool(view,message);
      } else if (["notice","error"].includes(message.role)&&!councilTurns.has(message.turn)) {
        const view=turnView(running&&!running.mode?.startsWith("council")&&message.turn===turn?running.prompt_id:"saved-"+message.turn);
        appendMessage(message,view.actions);
      } else if (!(message.role==="assistant" && councilTurns.has(message.turn) && !message.content)) {
        appendMessage(message);
      }
    }
    turnViews.forEach(view=>renderTurn(view));
    el.messages.querySelectorAll(".council-run").forEach(grid=>{if(grid.dataset.run!==running?.prompt_id)councilResult(grid);});
    if (running?.mode?.startsWith("council")) councilGrid(running.prompt_id,running.mode);
    scrollToBottom();
  }

  function appendMessage(message,target=el.messages) {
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
    target.appendChild(wrapper);
    if (message.role === "user") updatePromptNavigation();
    return wrapper;
  }

  // Prompt navigation only scrolls already-sent user messages. It does not
  // touch the draft, message contents, tool actions or the current session.
  let promptNavTarget = null, promptNavFrame = 0, promptNavItems = [], promptNavLocale = "", lastPromptIndex = -1;
  function promptItems() {
    return Array.from(el.messages.querySelectorAll(":scope > .message.user"));
  }
  function currentPromptIndex(items) {
    if (!items.length) return -1;
    if (promptNavTarget && items.includes(promptNavTarget)) return items.indexOf(promptNavTarget);
    const container = el.messages;
    if (container.scrollTop + container.clientHeight >= container.scrollHeight - 48) return items.length - 1;
    const top = container.getBoundingClientRect().top + Math.min(96, container.clientHeight * .2);
    let lo = 0, hi = items.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (items[mid].getBoundingClientRect().top <= top) lo = mid + 1; else hi = mid;
    }
    return Math.max(0, lo - 1);
  }
  function hidePromptPreview() {
    $("prompt-preview").hidden = true;
  }
  function showPromptPreview(button) {
    const preview = $("prompt-preview"), parent = preview.parentElement;
    preview.textContent = button.getAttribute("aria-label");
    preview.hidden = false;
    const bounds = parent.getBoundingClientRect(), tick = button.getBoundingClientRect();
    preview.style.top = `${Math.max(8, Math.min(bounds.height-preview.offsetHeight-8,tick.top-bounds.top+(tick.height-preview.offsetHeight)/2))}px`;
  }
  function updatePromptNavigation(items = promptItems(), index = currentPromptIndex(items)) {
    const nav = $("prompt-nav"), ticks = $("prompt-ticks");
    nav.hidden = items.length < 2;
    nav.parentElement.classList.toggle("has-prompt-nav", !nav.hidden);
    if (nav.hidden) { promptNavTarget = null; hidePromptPreview(); }
    const locale = document.documentElement.lang;
    // Rebuild only when the submitted prompt nodes themselves change.
    if (locale !== promptNavLocale || items.length !== promptNavItems.length || items.some((item,i) => item !== promptNavItems[i])) {
      ticks.replaceChildren();
      hidePromptPreview();
      promptNavItems = items;
      promptNavLocale = locale;
      lastPromptIndex = -1;
      items.forEach((item,i) => {
        const button = document.createElement("button");
        button.type = "button";
        button.className = "prompt-tick";
        button.dataset.promptIndex = String(i);
        const words = (item.querySelector(".bubble")?.textContent || "").replace(/\s+/g," ").trim();
        const snippet = words.length > 110 ? words.slice(0,109)+"…" : words;
        button.setAttribute("aria-label", `${t("Prompt")} ${i+1}: ${snippet}`);
        button.addEventListener("click", () => jumpToPrompt(i));
        button.addEventListener("mouseenter", () => showPromptPreview(button));
        button.addEventListener("mouseleave", hidePromptPreview);
        button.addEventListener("focus", () => showPromptPreview(button));
        button.addEventListener("blur", hidePromptPreview);
        ticks.append(button);
      });
    }
    if (nav.hidden) return;
    const count = `${index+1} / ${items.length}`;
    if ($("prompt-position").textContent !== count) $("prompt-position").textContent = count;
    if (index !== lastPromptIndex) {
      for (const button of ticks.children) {
        const active = Number(button.dataset.promptIndex) === index;
        if (active) button.setAttribute("aria-current","true");
        else button.removeAttribute("aria-current");
      }
      const selected = ticks.children[index];
      if (selected) {
        const rect = selected.getBoundingClientRect(), bounds = ticks.getBoundingClientRect();
        if (rect.top < bounds.top) ticks.scrollTop -= bounds.top-rect.top;
        else if (rect.bottom > bounds.bottom) ticks.scrollTop += rect.bottom-bounds.bottom;
      }
      lastPromptIndex = index;
    }
  }
  function jumpToPrompt(index, items = promptItems()) {
    if (items.length < 2 || index < 0 || index >= items.length) return false;
    const target = items[index], container = el.messages;
    promptNavTarget = target;
    state.followOutput = false;
    updatePromptNavigation(items,index);
    const reduce = state.prefs.reduced_motion || window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    const position = container.scrollTop + target.getBoundingClientRect().top - container.getBoundingClientRect().top - 18;
    container.scrollTo({top:Math.max(0,position),behavior:reduce ? "auto" : "smooth"});
    return true;
  }
  function jumpPrompt(delta) {
    const items = promptItems();
    return jumpToPrompt(currentPromptIndex(items)+delta,items);
  }
  function scrollToBottom() {
    if (state.followOutput) {
      promptNavTarget = null;
      el.messages.scrollTop = el.messages.scrollHeight;
    }
    updatePromptNavigation();
  }
  el.messages.addEventListener("scroll", () => {
    if (!promptNavTarget) state.followOutput = el.messages.scrollHeight - el.messages.clientHeight - el.messages.scrollTop <= 48;
    if (!promptNavFrame) promptNavFrame = requestAnimationFrame(() => {
      promptNavFrame = 0;
      updatePromptNavigation();
    });
  }, {passive: true});
  // User-initiated scrolling resumes automatic visible-prompt tracking.
  for (const event of ["wheel","touchstart","pointerdown","keydown"]) {
    el.messages.addEventListener(event, () => { promptNavTarget = null; }, {passive:true});
  }

  function upsertToolCard(tool, target = el.messages) {
    let card = target.querySelector(`[data-tool-key="${CSS.escape(tool.key||tool.id)}"]`);
    if (!card) {
      const article = document.createElement("article");
      article.className = "message assistant tool-event";
      const role = document.createElement("div");
      role.className = "role";
      role.textContent = "Tool";
      const bubble = document.createElement("div");
      bubble.className = "bubble";
      card = document.createElement("details");
      card.open = state.prefs.transcript === "verbose" || tool.status==="error" || !!tool.permission;
      card.className = "tool-card";
      card.dataset.toolId = tool.id;
      card.dataset.toolKey = tool.key||tool.id;
      card.innerHTML = `<summary class="tool-head"><strong>${escapeHtml(tool.name || "tool")}</strong><span class="tool-subtitle"></span><span class="tool-status"></span></summary><div class="tool-body"></div>`;
      bubble.appendChild(card);
      article.appendChild(role);
      article.appendChild(bubble);
      target.appendChild(article);
    }
    const status = card.querySelector(".tool-status");
    const body = card.querySelector(".tool-body");
    const subtitle=card.querySelector(".tool-subtitle");
    const detail=typeof tool.input?.path==="string" ? tool.input.path : typeof tool.input?.command==="string" ? tool.input.command : String(tool.description||"").split("\n")[0];
    subtitle.textContent=detail;subtitle.title=detail;

    status.textContent = tool.status==="unconfirmed"?t("No recorded result"):tool.status==="pending"?t("Approval required"):tool.status==="cancelled"?t("Cancelled"):tool.status || "running";
    status.className = `tool-status ${tool.status || "running"}`;
    if (tool.status==="error") card.open=true;
    const currentDialog=card._permissionDialog?.isConnected ? card._permissionDialog : null;
    if (currentDialog && (!tool.permission||currentDialog.dataset.requestId!==tool.permission.request_id)) currentDialog.remove();
    body.innerHTML = "";
    if (tool.description) body.insertAdjacentHTML("beforeend", renderToolDescription(tool.description, !tool.diff));
    if (tool.input != null) body.insertAdjacentHTML("beforeend", renderToolInput(tool));
    if (tool.output != null) {
      let language = "";
      if (typeof tool.output === "string" && /^[\s]*[\[{]/.test(tool.output)) {
        try { JSON.parse(tool.output); language = "json"; } catch { /* command output is normally plain text */ }
      }
      body.insertAdjacentHTML("beforeend", renderCodeBlock(tool.output,language,t("Output")));
    }
    if (tool.diff) body.insertAdjacentHTML("beforeend", renderDiff(tool.diff));
    if (tool.permission && state.canWrite && (!tool.permission.council || state.admin) && !card._permissionDialog?.isConnected) {
      const permissionSession = state.currentSession?.id;
      const permissionPrompt = state.currentPrompt;
      const box = document.createElement("dialog");
      box.setAttribute("aria-label", "Tool approval");
      box.className = "permission-box";
      box.dataset.requestId=tool.permission.request_id;
      const mcpApproval = ["mcp_call","mcp_list"].includes(tool.name);
      box.innerHTML = `<strong>${escapeHtml(tool.name)}</strong>${renderToolDescription(tool.permission.description || t("Allow this action?"))}` +
        '<div class="permission-actions">' +
        '<button type="button" class="allow" data-decision="allow">' + escapeHtml(t(mcpApproval ? 'Allow once' : 'Allow')) + '</button>' +
        '<button type="button" class="deny" autofocus data-decision="deny">' + escapeHtml(t('Deny')) + '</button>' +
        (mcpApproval ? '' : '<button type="button" data-decision="allow_always">Always allow</button>' + '<button type="button" data-decision="deny_always">Always deny</button>') +
        '</div>';
      box.querySelectorAll("button").forEach((button) => {
        button.addEventListener("click", async () => {
          const requestId=box.dataset.requestId;
          box.querySelectorAll("button").forEach(b=>b.disabled=true);
          try {
            await resolvePermission(permissionSession, permissionPrompt, requestId, button.dataset.decision);
            if(tool.permission?.request_id===requestId) {
              tool.permission=null;
              if(tool.status==="pending")tool.status="running";
              upsertToolCard(tool,target);
            }
            box.remove();
          } catch (error) {
            if(error.status===404) {
              tool.permission=null;
              if(tool.status==="pending")tool.status="unconfirmed";
              upsertToolCard(tool,target);
              return;
            }
            box.querySelectorAll("button").forEach(b=>b.disabled=false);
            el.statusStat.textContent = `Permission failed: ${error.message}`;
          }
        });
      });
      card._permissionDialog=box;
      el.messages.appendChild(box);
      box.addEventListener("cancel", event => {
        event.preventDefault();
        box.querySelector(".deny").click();
      });
      box.showModal();
    }
    scrollToBottom();
    return card;
  }

  async function resolvePermission(sessionId, promptId, requestId, decision) {
    if (!state.streaming || state.currentSession?.id !== sessionId || state.currentPrompt !== promptId) {
      throw Object.assign(new Error("Permission request is no longer current"), {status:404});
    }
    await api(`/sessions/${encodeURIComponent(sessionId)}/permissions/${encodeURIComponent(requestId)}`, {
      method: "POST",
      body: { decision },
    });
  }

  async function loadModels() {
    const data = await api("/models");
    state.connections = data.connections || [];
    renderModels();
  }

  if (typeof window !== "undefined") window.addEventListener("accordcode:connections-changed", () => {
    if (state.token) loadModels().catch(reportError);
  });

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
      state.drafts.set(oldId || null, {text: el.promptInput.value, mode: el.modeSelect.value});
      const draft = state.drafts.get(id);
      el.promptInput.value = draft?.text || '';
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
    renderMessages(detail.running, detail.running?.turn ?? detail.turn);
    layout(state.currentMessages.length > 0, true);
    renderSessions();
    const mode = keepComposer || id === oldId ? el.modeSelect.value : state.drafts.get(id)?.mode;
    el.modeSelect.value = detail.running?.mode || (mode?.startsWith("council") || state.currentSession.council ? preferredWorkMode(true) : preferredWorkMode(false));
    if (!el.modeSelect.value) el.modeSelect.value = preferredWorkMode(false);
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
    state.currentPrompt = null;
    el.messages.querySelectorAll(".permission-box").forEach(box => box.remove());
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
    if(state.promptFailure?.sessionId!==sessionId||state.promptFailure?.promptId!==promptId)state.promptFailure=null;
    state.currentPrompt = promptId;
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
      if (state.streamAbort === controller) {
        state.streamAbort = null;
        state.currentPrompt = null;
      }
    }
  }

  function handleEvent(sessionId, promptId, name, data, tools, markFinished) {
    const type = data.type || name;
    if (data.prompt_id !== promptId) {
      return;
    }
    const currentPhase=activeCouncilPhase(promptId);
    const council=!!el.messages.querySelector(`[data-run="${CSS.escape(promptId)}"]`)||el.modeSelect.value.startsWith("council");
    const view=council?null:turnView(promptId);
    const target=currentPhase?.querySelector(".council-tools") || view?.actions || el.messages;
    const callMap=view?.calls || tools;
    const activeKey=(currentPhase?.dataset.agent||"")+":";
    const keyFor=id=>{
      if(Number.isSafeInteger(data.response_index))return (view?"":activeKey)+data.response_index+":"+id;
      // Compatibility with earlier API events: match only the unique active
      // call. Never merge two different executions sharing a provider ID.
      const candidates=[...callMap.entries()].filter(([,item])=>item.id===id&&(!item.target||item.target===target));
      const live=candidates.filter(([,item])=>!["done","error","cancelled"].includes(item.status));
      if(live.length===1)return live[0][0];
      if(candidates.length===1)return candidates[0][0];
      return (view?Math.max(0,view.next-1)+":":activeKey)+id;
    };
    if (type === "council_start" || type === "council_done") {
      const grid=councilGrid(promptId,el.modeSelect.value);
      const phase=councilPhase(grid,data,type==="council_start");
      $("progress").textContent=t(({planner:"Planner",critic:"Critic",implementer:"Implementer",reviewer:"Reviewer",fixer:"Fix"})[data.role] || data.role) + " · " + t(type==="council_start"?"Running…":(data.status==="completed"?"Completed":data.status||"Completed"));
      scrollToBottom();
    } else if (type === "diff") {
      appendMessage({role: "tool", name: "Changes", diff: data.text});
      updateChanges();
      scrollToBottom();
    } else if (type === "text_delta" || type === "reasoning_delta") {
      if (currentPhase) { councilDelta(currentPhase,type,data.text||"",data.reasoning_chars_per_second); return; }
      if(!view)return;
      const part=responsePart(view,data.response_index);
      if(part.complete)return; // saved/replayed iteration
      if(type==="reasoning_delta")part.reasoning+=data.text||"";
      else part.text+=data.text||"";
      renderTurn(view,data.reasoning_chars_per_second);
    } else if (type === "message_complete" && view) {
      const part=responsePart(view,data.response_index);
      if(part.complete)return;
      part.complete=true;
      if(typeof data.text==="string")part.text=data.text;
      if(typeof data.reasoning==="string")part.reasoning=data.reasoning;
      part.interrupted=!!data.interrupted;
      part.action=!!data.tool_calls?.length;
      if(part.action)workNote(view,part);
      view.next=Math.max(view.next,part.index+1);
      renderTurn(view);
    } else if (type === "metrics") {
      // Scout usage belongs to its tool invocation; it must not replace the
      // current assistant/phase's actual generation rate.
      if (data.metrics?.role === "scout") return;
      if (currentPhase) {
        currentPhase._metric=data.metrics;
        currentPhase.closest(".council-agent").querySelector(".council-metrics").textContent=councilMetrics(data.metrics);
        decorateThinking(currentPhase.querySelector(".council-thinking"),data.metrics);
      }
      else if(view) {
        const part=responsePart(view,data.response_index);part.metrics=data.metrics;
        view.metrics=data.metrics;renderTurn(view);
      }
    } else if (type === "tool_start") {
      const key=keyFor(data.id), existing=callMap.get(key);
      if(view) {
        const part=Number.isSafeInteger(data.response_index)?view.parts.get(data.response_index):!existing?[...view.parts.values()].sort((a,b)=>a.index-b.index).at(-1):null;
        if(part&&!part.action) {part.action=true;part.complete=true;workNote(view,part);view.next=Math.max(view.next,part.index+1);}
        renderTurn(view);
      }
      const tool=existing||{id:data.id,key,name:data.name,status:"running"};
      Object.assign(tool,{name:data.name,description:data.description,input:data.input,target});
      if(tool.status==="unconfirmed")tool.status="running";
      callMap.set(key,tool);upsertToolCard(tool,target);
    } else if (type === "tool_result") {
      const key=keyFor(data.id),tool=callMap.get(key)||{id:data.id,key,name:data.name,target};
      Object.assign(tool,{status:data.is_error?"error":"done",output:data.output,diff:data.diff,duration_ms:data.duration_ms,permission:null});
      callMap.set(key,tool);upsertToolCard(tool,tool.target||target);updateChanges();
    } else if (type === "permission_request") {
      // New servers send an exact call ID. Old servers call tools serially;
      // only an unambiguous currently executing tool may be associated.
      const matches=[...callMap.values()].filter(tool=>tool.name===data.tool&&tool.status==="running"&&(!tool.target||tool.target===target));
      const tool=data.call_id?callMap.get(keyFor(data.call_id)):matches.length===1?matches[0]:null;
      const approvalId=data.call_id||"approval-"+data.request_id;
      const attach=tool||{id:approvalId,key:keyFor(approvalId),name:data.tool,target,status:"running"};
      if(["done","error"].includes(attach.status))return;
      callMap.set(keyFor(attach.id),attach);
      const show=()=>{
        if(state.currentSession?.id!==sessionId||state.currentPrompt!==promptId||!state.streaming||["done","error","cancelled"].includes(attach.status)||attach.resolvedRequests?.has(data.request_id))return;
        attach.permission={...data,council};attach.status="pending";upsertToolCard(attach,target);
      };
      if(data.call_id) {
        // A reconnect may replay an already answered request. Check the
        // authenticated current pending list before creating the modal.
        api(`/sessions/${encodeURIComponent(sessionId)}`).then(detail=>{
          const pending=detail.running?.pending_permissions;
          if(detail.running?.prompt_id===promptId&&(!Array.isArray(pending)||pending.includes(data.request_id)))show();
        }).catch(reportError);
      } else show(); // compatibility with older, serial-tool servers
    } else if (type === "permission_resolved") {
      const tool=callMap.get(keyFor(data.call_id)) || [...callMap.values()].find(item=>item.permission?.request_id===data.request_id);
      if(tool) {
        (tool.resolvedRequests ||= new Set()).add(data.request_id);
        if(tool.permission?.request_id===data.request_id)tool.permission=null;
        if(tool.status==="pending")tool.status=data.accepted?"running":"unconfirmed";
        upsertToolCard(tool,tool.target||target);
      }
    } else if (type === "notice") {
      if (data.text) state.currentMessages.push({ role: "notice", content: data.text });
      appendMessage({ role: "notice", content: data.text || "" },view?.actions||el.messages);
    } else if (type === "error") {
      if (data.message) {
        appendMessage({ role: "error", content: data.message },view?.actions||el.messages);
        state.promptFailure={sessionId,promptId,message:data.message};
        reportError(new Error(data.message));
      }
    } else if (type === "finished") {
      const grid=el.messages.querySelector(`[data-run="${CSS.escape(promptId)}"]`);
      if (grid) { finishCouncil(grid,data); $("progress").textContent=t(data.interrupted?"Cancelled":data.ok?"Completed":"Stopped"); }
      const failure=state.promptFailure;
      setBusy(false);
      if(failure?.sessionId===sessionId&&failure?.promptId===promptId){
        if(!data.interrupted&&data.ok===false) reportError(new Error(failure.message));
        else $("feedback").textContent="";
        state.promptFailure=null;
      }
      el.messages.querySelectorAll("dialog").forEach(box => box.remove());
      markFinished();
      if (state.streamAbort) state.streamAbort.abort();
      for (const tool of callMap.values()) {
        if(tool.status==="pending"||tool.status==="running") {
          tool.permission=null;tool.status=data.interrupted?"cancelled":"unconfirmed";
          upsertToolCard(tool,tool.target||target);
        }
      }
      if(view) {
        const last=[...view.parts.values()].sort((a,b)=>a.index-b.index).at(-1);
        if(last&&(data.interrupted||data.ok===false))last.interrupted=true;
        if(data.interrupted) appendMessage({role:"notice",content:t("Generation cancelled.")},view.actions);
        renderTurn(view);
      }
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
    const command = (!$("slash-menu").hidden && matchingSlash()[slashSelected]) || slashCandidates().find(item => item.name === el.promptInput.value.trim());
    if (command) { runSlash(command); return; }
    return exclusive(submitPrompt);
  }

  const fitsPrompt = text => new TextEncoder().encode(text).length <= 32 * 1024;
  async function submitPrompt() {
    const text = el.promptInput.value.trim();
    if (!text || state.streaming || state.disconnected || state.currentSession?.archived || (state.currentSession?.council&&!state.admin)) return;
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
        body: { text, mode },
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
      if (mode.startsWith("council")) councilGrid(started.prompt_id, mode);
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
    const month = new Date().getMonth();
    root.dataset.season = prefs.winter_decorations !== false && (month === 11 || month < 2) ? "winter" : "none";
    root.dataset.highContrast = String(!!prefs.high_contrast);
    root.style.setProperty("--code-size", `${prefs.code_font_size || 13}px`);
    document.documentElement.dataset.transcript = prefs.transcript;
    document.documentElement.style.setProperty('--size', `${prefs.font_size}px`);
    window.setLanguage(prefs.language);
    if (!state.currentMessages.length && !state.streaming) el.modeSelect.value = preferredWorkMode(el.modeSelect.value.startsWith("council"));
    if (!state.currentMessages.length) el.sessionTitle.textContent = state.detail?.session?.first_message || t('New task');
    if (previous.show_environment !== prefs.show_environment && state.currentMessages.length) {
      el.appShell.classList.toggle('inspecting', prefs.show_environment && window.innerWidth >= 1060);
    }
    if (previous.transcript !== prefs.transcript) {
      el.messages.querySelectorAll('.tool-card, .thinking').forEach(card => {
        if (!card.querySelector('dialog')) card.open = prefs.transcript === 'verbose' || card.querySelector(".tool-status.error")!=null;
      });
    }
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
  const hasPopovers = typeof HTMLElement !== "undefined" && typeof HTMLElement.prototype.showPopover === "function";
  function popupIsOpen(popup) {
    return hasPopovers ? popup.matches(":popover-open") : popup.classList.contains("fallback-open");
  }
  function openPopups() {
    return hasPopovers ? [...document.querySelectorAll(".popup:popover-open")] : [...document.querySelectorAll(".popup.fallback-open")];
  }
  function hidePopup(popup) {
    if (hasPopovers) popup.hidePopover();
    else popup.classList.remove("fallback-open");
    document.querySelectorAll(`[popovertarget="${popup.id}"]`).forEach(button => button.setAttribute("aria-expanded","false"));
  }
  // Anchor the popup to the actual folder chip instead of opening a file chooser
  // on every click. Stored session IDs, not arbitrary paths, identify recent folders.
  const contextPopup = $("context-panel");
  const contextTrigger = $("context-open");
  function positionContextMenu() {
    const rect = contextTrigger.getBoundingClientRect();
    const width = Math.min(285, window.innerWidth - 16);
    const above = rect.top > window.innerHeight - rect.bottom;
    contextPopup.style.width = width + "px";
    contextPopup.style.left = Math.max(8, Math.min(rect.right - width, window.innerWidth - width - 8)) + "px";
    contextPopup.style.right = "auto";
    contextPopup.style.top = above ? "auto" : (rect.bottom + 8) + "px";
    contextPopup.style.bottom = above ? (window.innerHeight - rect.top + 8) + "px" : "auto";
    contextPopup.style.maxHeight = Math.max(80, (above ? rect.top : window.innerHeight - rect.bottom) - 16) + "px";
  }
  contextPopup.addEventListener("beforetoggle", event => {
    if (event.newState === "open") positionContextMenu();
  });
  const projectPopup = $("project-menu");
  const projectTrigger = $("project-open");
  function projectPath() {
    return state.workspaceInfo?.workspace || workspace || "";
  }
  function projectMenuStatus(text) {
    const feedback = $("project-feedback");
    feedback.textContent = text;
    feedback.hidden = !text;
  }
  function positionProjectMenu() {
    const rect = projectTrigger.getBoundingClientRect();
    const width = Math.min(316, window.innerWidth - 16);
    projectPopup.style.width = width + "px";
    projectPopup.style.left = Math.max(8, Math.min(rect.left, window.innerWidth - width - 8)) + "px";
    projectPopup.style.bottom = Math.max(12, window.innerHeight - rect.top + 8) + "px";
  }
  function renderProjectMenu() {
    const path = projectPath();
    $("project-current-name").textContent = path.split("/").filter(Boolean).pop() || "/";
    $("project-current-path").textContent = path;
    $("project-copy").disabled = !path;
    const recent = $("project-recent");
    recent.replaceChildren();
    const seen = new Set([path]);
    // Each folder uses its latest persisted session as a safe native navigation key.
    for (const session of [...state.sessions].sort((a,b)=>(b.updated_at || 0)-(a.updated_at || 0))) {
      if (!session.cwd?.startsWith("/") || seen.has(session.cwd) || !/^[a-zA-Z0-9_][a-zA-Z0-9_-]{0,127}$/.test(session.id)) continue;
      seen.add(session.cwd);
      const link = document.createElement("a");
      link.href = "accordcode://folder/" + encodeURIComponent(session.id);
      link.title = session.cwd;
      const details = document.createElement("span");
      const name = document.createElement("strong");
      name.textContent = session.cwd.split("/").filter(Boolean).pop() || "/";
      const label = document.createElement("small"); label.textContent = session.cwd;
      details.append(name, label); link.append(details);
      recent.append(link);
      if (recent.children.length === 5) break;
    }
    $("project-recent-section").hidden = !recent.children.length;
  }
  projectPopup.addEventListener("beforetoggle", event => {
    projectTrigger.setAttribute("aria-expanded", String(event.newState === "open"));
    if (event.newState === "open") {
      projectMenuStatus("");
      renderProjectMenu();
      positionProjectMenu();
    }
  });
  if (typeof window !== "undefined") {
    window.addEventListener("resize", () => { if (popupIsOpen(projectPopup)) positionProjectMenu(); if (popupIsOpen(contextPopup)) positionContextMenu(); });
    // Old WebKit releases can render the application but lack the native top
    // layer. Keep account, project and other existing menus dismissible there.
    if (!hasPopovers) {
      document.body.classList.add("fallback-popovers");
      for (const button of document.querySelectorAll("[popovertarget]")) {
        button.setAttribute("aria-expanded", "false");
        button.onclick = () => {
          const popup = $(button.getAttribute("popovertarget"));
          const wasOpen = popupIsOpen(popup);
          openPopups().forEach(hidePopup);
          if (!wasOpen) {
            if (popup === projectPopup) { projectMenuStatus(""); renderProjectMenu();positionProjectMenu(); }
            if (popup === contextPopup) positionContextMenu();
            popup.classList.add("fallback-open");
            button.setAttribute("aria-expanded", "true");
          }
        };
      }
      document.addEventListener("click", event => {
        if (!event.target.closest(".popup,[popovertarget]")) openPopups().forEach(hidePopup);
      });
      document.addEventListener("keydown", event => {
        if (event.key === "Escape" && openPopups().length) {event.stopImmediatePropagation();openPopups().forEach(hidePopup);}
      });
    }
  }
  $("project-copy").onclick = async () => {
    const path = projectPath();
    if (!path) return;
    try {
      // WebKitGTK may deny the asynchronous clipboard API. Try the
      // gesture-bound legacy copy first so no native permission hack is needed.
      const input = document.createElement("textarea");
      input.value = path;
      input.setAttribute("readonly", "");
      input.style.cssText = "position:fixed;left:-9999px;top:0";
      projectPopup.append(input);
      input.select();
      let copied;
      try { copied = document.execCommand?.("copy"); }
      finally { input.remove(); }
      if (!copied) await navigator.clipboard.writeText(path);
      projectMenuStatus(t("Copied path"));
    } catch (error) {
      projectMenuStatus(t("Could not copy. Select and copy the path above."));
    } finally { $("project-copy").focus(); }
  };
  for (const id of ["project-choose", "project-new-window", "project-recent"]) {
    $(id).addEventListener("click", event => {
      // Don't prevent default; the GTK host requires an actual user gesture.
      if (event.target.closest("a")) hidePopup(projectPopup);
    });
  }
  async function loadWorkspace() {
    if (!state.admin) return;
    const info = await api("/desktop/workspace");
    state.workspaceInfo = info;
    state.canWrite = info.sandbox !== "read-only";
    if (!state.streaming) syncModes();
    const folder = $("folder");
    if (popupIsOpen(projectPopup)) renderProjectMenu();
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
      $('settings-direct').hidden = $('settings-fallback').hidden = !state.admin;
      $('project-open').hidden = !state.admin;
      if ($("plugins-open")) $("plugins-open").hidden = !state.admin;
      if (state.admin) {
        await loadPreferences().catch(reportError);
        await loadWorkspace().catch(()=>{});
        if (!state.streaming) el.modeSelect.value = preferredWorkMode(false);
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
  // Slash actions expose only desktop operations already supported by this client.
  // Never forward these actions to shell or pretend terminal-only commands work here.
  let slashSelected = 0, slashDismissed = null;
  function settingsPage(key) {
    $("settings-open").click();
    document.querySelector(`#settings-nav [data-page="${key}"]`)?.click();
  }
  function focusPicker(select) {
    select.focus();
    try { select.showPicker?.(); } catch { /* non-Chromium and virtual keyboards still get focus */ }
  }
  function revealEnvironment() {
    el.appShell.classList.add("inspecting");
    $("details").setAttribute("aria-pressed", "true");
  }
  function modeAvailable(mode) {
    return !el.modeSelect.disabled && [...el.modeSelect.options].some(option => option.value === mode && !option.disabled && !option.hidden);
  }
  function slashCandidates() {
    if (state.pending || state.streaming || state.disconnected || state.currentSession?.archived || el.promptInput.readOnly) return [];
    return [
      ["/plan", "Plan · read only", () => setMode("plan"), modeAvailable("plan")],
      ["/council", state.canWrite ? "Council · confirm edits" : "Council · review", () => setMode(preferredWorkMode(true)), modeAvailable(preferredWorkMode(true))],
      ["/model", "Model", () => focusPicker(el.modelSelect), !el.modelSelect.disabled],
      ["/permissions", "Permissions", () => focusPicker(el.modeSelect), !el.modeSelect.disabled],
      ["/context", "Context", () => { const popup = $("context-panel"); if (!popupIsOpen(popup)) document.querySelector('[popovertarget="context-panel"]').click(); }, true],
      ["/diff", "View diff", revealEnvironment, !!state.currentSession],
      ["/cost", "Cost", revealEnvironment, !!state.currentSession],
      ["/status", "Environment", revealEnvironment, true],
      ["/sessions", "Search tasks", () => { openSidebar(); $("search").focus(); }, true],
      ["/fork", "Fork this session", () => $("fork").click(), state.admin && !!state.currentSession && !$("fork").disabled],
      ["/config", "Settings", () => settingsPage("work"), state.admin],
      ["/help", "Shortcuts", () => settingsPage("help"), state.admin],
      ["/connections", "Connections", () => settingsPage("connections"), state.admin],
      ["/plugins", "Plugins", () => settingsPage("plugins"), state.admin],
      ["/skills", "Skills & commands", () => settingsPage("skills"), state.admin],
      ["/hooks", "Hooks", () => settingsPage("hooks"), state.admin],
    ].filter(item => item[3]).map(([name,label,run]) => ({name,label,run}));
  }
  function matchingSlash() {
    const text = el.promptInput.value;
    if (!/^\/[a-z-]*$/i.test(text) || text === slashDismissed) return [];
    return slashCandidates().filter(item => item.name.startsWith(text.toLowerCase()));
  }
  function hideSlash(dismiss = false) {
    $("slash-menu").hidden = true;
    el.promptInput.removeAttribute("aria-activedescendant");
    if (dismiss) slashDismissed = el.promptInput.value;
  }
  function runSlash(command) {
    // Re-check permitted actions even if streaming or permissions changed after drawing.
    const available = slashCandidates().find(item => item.name === command.name);
    if (!available) { hideSlash(); return; }
    el.promptInput.value = "";
    el.promptInput.oninput();
    hideSlash();
    available.run();
  }
  function drawSlash(reset = true) {
    const matches = matchingSlash();
    const menu = $("slash-menu");
    menu.replaceChildren();
    if (!matches.length || document.activeElement !== el.promptInput) { hideSlash(); return; }
    if (reset) slashSelected = 0;
    slashSelected = Math.max(0, Math.min(matches.length - 1, slashSelected));
    matches.forEach((item,index) => {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "slash-option";
      button.id = `slash-option-${index}`;
      button.setAttribute("role","option");
      button.setAttribute("aria-selected", String(index === slashSelected));
      button.tabIndex = -1;
      const name = document.createElement("code");
      name.textContent = item.name;
      const description = document.createElement("span");
      description.textContent = t(item.label);
      button.append(name, description);
      button.addEventListener("mousedown", event => event.preventDefault());
      button.addEventListener("click", () => runSlash(item));
      menu.append(button);
    });
    menu.hidden = false;
    const selected = menu.children[slashSelected];
    el.promptInput.setAttribute("aria-activedescendant", selected.id);
    selected.scrollIntoView({block:"nearest"});
  }
  el.promptInput.addEventListener("focus", () => drawSlash());
  el.promptInput.addEventListener("blur", () => hideSlash());
  $("mode-top").addEventListener("click", () => {
    const menu = $("mode-top-menu");
    menu.replaceChildren();
    for (const option of el.modeSelect.options) {
      if (option.hidden) continue;
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = option.textContent;
      button.disabled = el.modeSelect.disabled || option.disabled;
      button.setAttribute("aria-pressed", String(el.modeSelect.value === option.value));
      button.onclick = () => { hidePopup(menu); if (!button.disabled && modeAvailable(option.value)) setMode(option.value); };
      menu.append(button);
    }
  });
  el.promptInput.addEventListener("keydown", (event) => {
    if (!event.isComposing && !$("slash-menu").hidden) {
      const matches = matchingSlash();
      if (event.key === "Escape") {
        event.preventDefault(); event.stopPropagation(); hideSlash(true); return;
      }
      if (matches.length && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
        event.preventDefault();
        slashSelected = (slashSelected + (event.key === "ArrowDown" ? 1 : matches.length - 1)) % matches.length;
        drawSlash(false); return;
      }
      if (matches.length && ((event.key === "Enter" && !event.shiftKey) || (event.key === "Tab" && !event.shiftKey))) {
        event.preventDefault(); event.stopPropagation(); runSlash(matches[slashSelected]); return;
      }
    }
    if (event.key === "Enter" && !event.isComposing && !event.shiftKey && (state.prefs.send_enter || event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      el.composer.requestSubmit();
    }
  });

  function reportError(error) {
    $("feedback").textContent = error.message;
    el.statusStat.textContent = error.message;
  }

  function preferredWorkMode(council) { return council ? (state.canWrite ? "council-write" : "council") : (state.canWrite ? "write" : "plan"); }

  function syncModes() {
    const allowed = state.admin && (!state.currentMessages.length || state.currentSession?.council);
    for (const option of el.modeSelect.options) {
      if (option.value.startsWith('council')) option.disabled = !allowed || (option.value==="council-write"&&!state.canWrite);
      else option.disabled=!!state.currentSession?.council || (option.value==='write'&&!state.canWrite);
      // Keep read-only modes for an enforced read-only workspace or a running
      // historical plan, never advertise them as selectable normal work modes.
      option.hidden = state.canWrite && ["plan","council"].includes(option.value);
    }
    if (el.modeSelect.selectedOptions[0]?.disabled || (!state.streaming && !state.detail?.running && el.modeSelect.selectedOptions[0]?.hidden)) el.modeSelect.value = preferredWorkMode(!!state.currentSession?.council || el.modeSelect.value.startsWith("council"));
    const council = el.modeSelect.value.startsWith('council');
    $('council').hidden = !council || !state.streaming;
    $('council-intro').hidden = !council || !!state.currentMessages.length;
    $('review').hidden = council || !allowed;
    el.appShell.classList.toggle('reviewing', council);
    $('council-hint').textContent = t(el.modeSelect.value === 'council-write' ? 'The Council plans, critiques, implements with tool approvals, and reviews the result.' : 'The Planner and Critic work without editing files. Implementer and Reviewer are skipped.');
  }

  function showCouncil() {
    syncModes();
    $("progress").textContent = t(el.modeSelect.value==="council-write"?"Plan → implement → review":"Planner & critic");
  }

  el.modeSelect.onchange = showCouncil;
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
    hidePopup($("task-menu"));
    exclusive(() => editTask({pinned: !state.currentSession.pinned}));
  };
  $("task-archive").onclick = () => {
    hidePopup($("task-menu"));
    exclusive(() => editTask({archived: !state.currentSession.archived}));
  };
  $("task-rename").onclick = () => {
    hidePopup($("task-menu"));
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
    if (el.appShell.hidden || document.querySelector('dialog[open]')) return;
    if ((event.ctrlKey || event.metaKey) && (event.key === ',' || event.code === 'Comma')) {
      if (!state.admin) return;
      event.preventDefault();
      openPopups().forEach(hidePopup);
      $('settings-open').click();
      return;
    }
    if (openPopups().length) return;
    if (!event.defaultPrevented && event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.isComposing
      && (event.key === "ArrowUp" || event.key === "ArrowDown") && !$("prompt-nav").hidden && $("slash-menu").hidden) {
      event.preventDefault();
      jumpPrompt(event.key === "ArrowUp" ? -1 : 1);
      return;
    }
    if (event.key === 'Escape' && state.streaming && !event.isComposing) return stopGeneration();
    if (!(event.ctrlKey || event.metaKey)) return;
    if (event.key === "k" || event.code === 'KeyK') {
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
  $("review").onclick = () => setMode(preferredWorkMode(true));
  $("instructions").onclick = () => {
    el.promptInput.value += t("Instructions") + ': ';
    el.promptInput.oninput();
    el.promptInput.focus();
  };
  $("details").onclick = () => {
    $("details").setAttribute("aria-pressed", String(el.appShell.classList.toggle("inspecting")));
  };
  if (typeof MutationObserver !== "undefined") new MutationObserver(() => {
    $("details").setAttribute("aria-pressed", String(el.appShell.classList.contains("inspecting")));
  }).observe(el.appShell, {attributes:true,attributeFilter:["class"]});
  el.promptInput.oninput = () => {
    el.promptInput.style.height = "auto";
    el.promptInput.style.height = Math.min(180, el.promptInput.scrollHeight) + "px";
    updateSendButton();
    slashDismissed = null;
    drawSlash();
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
    module.exports = { escapeHtml, highlightCode, renderCodeBlock, renderToolDescription, renderToolInput, renderMarkdown, renderDiff, handleEvent, updateStats, fitsPrompt, parseSseStream };
  }
})();
