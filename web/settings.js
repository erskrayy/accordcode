// Preferences are edited as a draft. Only apply the server's confirmed values.
function createSettings(api, apply, getConnections, refreshWorkspace = () => {}, refreshModels, suggestEdit) {
  const $ = id => document.getElementById(id);
  const dialog = $("settings");
  const search = $("settings-search");
  const nav = $("settings-nav");
  const body = $("settings-body");
  const save = $("settings-save");
  const status = $("save-status");
  const t = window.uiText;
  const endpoint = "/desktop/preferences";
  const pages = {work: "General", appearance: "Appearance", agent: "Agent & models", usage:"Usage", connections: "Connections", devices: "Paired devices", mcp: "MCP servers", plugins: "Marketplace", skills: "Skills & commands", hooks: "Hooks", trust: "Security & trust", help: "Shortcuts"};
  const extraSearch = {
    agent: ["Reasoning effort", "Context window"],
    usage:["Input tokens","Output tokens","Cost","Requests"],
    connections:["API", "OpenRouter", "OAuth", "Provider accounts", "Native clients", "Check models"],
    devices:["Pair phone","Pairing code","Read-only access","Confirm edits","Revoke device"],
    mcp: ["Add server", "Test server", "Command", "Arguments", "Remove server", "Refresh MCP configuration"],
    plugins: ["Plugins","Claude Code","Codex","Browse plugins", "Install plugin", "Uninstall plugin"],
    skills: ["Skills", "Commands", "Delete skill"],
    hooks: ["Tool hooks", "Remove hook"],
    trust: ["Sandbox", "Tool approvals", "Local instructions"],
    help: ["Help", "Search tasks", "Send"],
  };
  const fields = {
    work: [
      ["send_enter", "Send with Enter"],
      ["show_environment", "Show task details in wide windows"],
    ],
    appearance: [
      ["language", "Language", {en: "English", ru: "Русский"}],
      ["theme", "Theme", {system:"System",dark: "Dark", dim: "Dim", light: "Light"}],
      ["interface_font", "Interface font", {system:"System",sans:"Sans-serif",serif:"Serif"}],
      ["code_font", "Code font", {system:"System",jetbrains:"JetBrains Mono",monospace:"Monospace"}],
      ["code_font_size", "Code font size", Object.fromEntries(Array.from({length:10},(_,i)=>[i+11,`${i+11} px`]))],
      ["transcript_width", "Transcript width", {narrow:"Narrow",normal:"Normal",wide:"Wide"}],
      ["reduced_motion", "Reduced motion"],
      ["winter_decorations", "Winter decorations"],
      ["high_contrast", "High contrast"],
      ["scroll_on_send", "Scroll to latest message on send"],
      ["font_size", "Font size", Object.fromEntries([13,14,15,16,17,18,19].map(n => [n, `${n} px`]))],
      ["transcript", "Transcript", {normal: "Normal", focus: "Compact", verbose: "Expanded"}],
    ],
  };
  // Groups only contain existing server-backed preferences. A server may omit
  // unsupported fields; omit empty groups too rather than exposing stubs.
  const fieldGroups = {
    work: [["Workspace & input", ["send_enter", "show_environment"]]],
    appearance: [
      ["Display", ["theme", "language", "high_contrast"]],
      ["Typography", ["interface_font", "font_size", "code_font", "code_font_size"]],
      ["Conversation", ["transcript_width", "transcript", "scroll_on_send"]],
      ["Motion & season", ["reduced_motion", "winter_decorations"]],
    ],
  };
  const navIcons = {
    work: "M2 4h16v12H2zM5 8h10m-10 3h7",
    appearance: "M10 2a8 8 0 1 0 0 16zM10 2a8 8 0 0 1 0 16",
    agent: "M10 2v3M5 5h10l2 3v7H3V8zM7 10v2m6-2v2M8 17h4",
    usage: "M3 16V9h3v7m3 0V4h3v12m3 0v-5h3v5",
    connections: "M6 2v5m8-5v5M4 7h12v2a6 6 0 01-12 0zM10 15v3",
    devices: "M6 2h8v16H6zM9 15h2",
    mcp: "M4 3h12v5H4zM4 12h12v5H4zM7 5.5h0m0 9h0",
    plugins: "M3 3h6v6H3zM11 3h6v6h-6zM3 11h6v6H3zM14 11v6m-3-3h6",
    skills: "M4 2h9l3 3v13H4zM13 2v4h3M7 10h6m-6 4h6",
    hooks: "M4 4l-2 2 2 2m12 4 2 2-2 2M10 3v11m-3-2 3 3 3-3",
    trust: "M10 2l7 3v5c0 4-3 6-7 8-4-2-7-4-7-8V5zM7 10l2 2 4-4",
    help: "M3 5h14v10H3zM6 8h1m2 0h1m2 0h1M6 12h8",
  };
  function navigationIcon(key) {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 20 20");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS(svg.namespaceURI, "path");
    path.setAttribute("d", navIcons[key]);
    svg.append(path);
    return svg;
  }
  const descriptions = {
    default_mode:"Choose whether a new task starts in read-only planning or confirm-edits mode.",
    send_enter:"Send a message with Enter; Shift+Enter inserts a new line.",
    show_environment:"Show changes, results, agents and sources beside a conversation.",
    theme:"Match your operating system or choose a fixed color scheme.",
    language:"Language of the interface. Your messages remain unchanged.",
    font_size:"Set the base text size throughout the interface.",
    interface_font:"Choose the system family or a sans-serif or serif fallback.",
    code_font:"Choose the font family for code and tool output.",
    code_font_size:"Adjust code and tool output independently from other text.",
    transcript_width:"Set the maximum conversation width in spacious windows.",
    transcript:"Control how much reasoning and tool output is expanded.",
    reduced_motion:"Reduce interface transitions and animation.",
    winter_decorations:"Decorate the empty workspace from December through February; hide snow during work.",
    high_contrast:"Increase the contrast of borders and text.",
    scroll_on_send:"Jump to the new message when you submit a prompt."
  };
  let current, draft, page, saving = false;
  let workspaceInfo, usage, extensions, mcp, mcpDraft, mcpHealth, devices, pairing, loading = null, loadError = "", notice = "", confirmation = null;
  let pluginName="", pluginSource="", epoch=0;
  const extensionPages = new Set(["agent", "plugins", "skills", "hooks"]);
  const setText = value => value == null ? "" : String(value);
  const clone = value => JSON.parse(JSON.stringify(value));
  const errorText = error => error?.message || String(error);
  function action(label, run, disabled = false) {
    const button = node("button", t(label));
    button.type = "button";
    button.disabled = disabled || saving;
    button.onclick = run;
    return button;
  }
  function heading(label) { body.append(node("h3", t(label))); }
  function hint(text) { body.append(node("p", t(text))); }
  function input(kind, label, value, changed) {
    const field = node("label", t(label));
    field.className = "settings-field";
    const control = document.createElement(kind === "textarea" ? "textarea" : "input");
    if (kind !== "textarea") control.type = kind;
    control.value = setText(value);
    control.autocomplete = "off";
    control.spellcheck = false;
    control.oninput = () => changed(control.value);
    if (kind === "textarea") control.rows = 3;
    field.append(control);
    return field;
  }
  function card(title, description) {
    const box = node("section");
    box.className = "settings-card";
    box.append(node("strong", title));
    if (description) box.append(node("p", description));
    body.append(box);
    return box;
  }
  function controls(parent, ...buttons) {
    const bar = node("section");
    bar.className = "settings-actions";
    bar.append(...buttons);
    parent.append(bar);
  }
  function confirmAction(text, run) {
    if (saving) return;
    confirmation = {text, run};
    draw();
  }
  async function transact(run) {
    if (saving) return;
    saving = true;
    confirmation = null;
    notice = "";
    dialog.inert = true;
    status.textContent = t("Saving…");
    try { await run(); }
    catch (error) { notice = errorText(error); }
    finally {
      dialog.inert = saving = false;
      status.textContent = "";
      draw();
    }
  }
  function ensureExtra(kind) {
    if (loading || loadError || (kind === "mcp" ? mcp : kind === "usage" ? usage : kind === "workspace" ? workspaceInfo : kind === "devices" ? devices : extensions)) return;
    loading = kind;
    const generation=epoch;
    // Render only after the current draw has finished, don't block the other pages.
    api(kind === "mcp" ? "/desktop/mcp" : kind === "usage" ? "/desktop/usage" : kind === "workspace" ? "/desktop/workspace" : kind === "devices" ? "/devices" : "/desktop/extensions").then(data => {
      if (generation!==epoch) return;
      if (kind === "mcp") {
        adoptMcp(data);
      } else if (kind === "usage") usage = data; else if (kind === "workspace") workspaceInfo=data; else if (kind === "devices") devices=data.devices || []; else extensions = data;
    }).catch(error => { if (generation===epoch) loadError = errorText(error); }).finally(() => {
      if (generation!==epoch) return;
      loading = null;
      if (dialog.open) draw();
    });
  }
  function devicePage() {
    hint("Pair another AccordCode client for this folder only. A remote PC needs a trusted HTTPS or authenticated SSH tunnel; 127.0.0.1 on your phone is not your PC.");
    const validCode = pairing && Number(pairing.expires_at) * 1000 > Date.now();
    const pairCard = card(t("Pair phone"), t("Open AccordCode on your phone, choose Add workspace, then enter the engine address and this one-time code."));
    if (validCode) {
      const code = node("code", pairing.code);
      code.className = "pairing-code";
      code.setAttribute("aria-label", t("Pairing code"));
      pairCard.append(code, node("small", t("Expires at") + " " + new Date(pairing.expires_at * 1000).toLocaleTimeString()));
    } else if (pairing) pairCard.append(node("p", t("Pairing code expired.")));
    controls(pairCard, action("New pairing code", () => transact(async () => {
      const result = await api("/devices/pairing", {method:"POST", body:{}});
      if (!/^[0-9a-f]{8}$/i.test(result.code) || !Number.isFinite(Number(result.expires_at))) throw Error(t("Invalid pairing response."));
      pairing = result;
      notice = t("Enter the code on your phone, then refresh this list.");
    })));
    heading("Paired devices");
    controls(body, action("Refresh devices", () => { devices=null; loadError=""; draw(); }));
    if (!devices) { ensureExtra("devices"); return; }
    if (!devices.length) hint("No paired devices yet.");
    const reload = async () => { devices = (await api("/devices")).devices || []; };
    for (const device of devices) {
      const pending = device.status !== "approved";
      const box = card(String(device.name || t("Unnamed device")), pending ? t("Pending approval") : device.file_access ? t("File access allowed") : t("Read-only access"));
      box.dataset.deviceId = String(device.id);
      const approve = allow => confirmAction((allow ? t("Allow this device to access and edit workspace files? Tool permissions and sandbox still apply.") : t("Approve this device for read-only access?")) + "\n" + device.name, () => transact(async () => {
        await api("/devices/" + encodeURIComponent(device.id) + "/approve", {method:"POST", body:{allow_files:allow}});
        await reload(); pairing = null; notice = t("Device permissions saved.");
      }));
      const buttons = [];
      if (pending || device.file_access) buttons.push(action("Approve read-only", () => approve(false)));
      if (pending || !device.file_access) buttons.push(action("Allow file access", () => approve(true)));
      buttons.push(action("Revoke device", () => confirmAction(t("Revoke this device’s future access to AccordCode?") + "\n" + device.name, () => transact(async () => {
        await api("/devices/" + encodeURIComponent(device.id), {method:"DELETE"});
        await reload(); notice = t("Device revoked.");
      }))));
      controls(box, ...buttons);
    }
  }
  function adoptMcp(data) {
    mcp = data;
    mcpHealth = data.health?.executed === false && data.health.revision === data.revision ? data.health : null;
    mcpDraft = clone(data.servers || []).map(server => ({...server, argsText: JSON.stringify(server.args || [])}));
  }
  function validateMcp() {
    return mcpDraft.map(s => {
      let args;
      try { args = JSON.parse(s.argsText); } catch { throw Error(t("Arguments must be a JSON array of strings.")); }
      if (!Array.isArray(args) || args.some(arg => typeof arg !== "string")) throw Error(t("Arguments must be a JSON array of strings."));
      return {id:s.id.trim(),command:s.command.trim(),args,enabled:!!s.enabled};
    });
  }
  function mcpPage() {
    if (!mcp) return ensureExtra("mcp");
    hint("MCP servers run locally in the configured sandbox. Every tool call requires approval. Do not put secrets in arguments.");
    row("Sandbox availability", t(mcp.available ? "Available" : "Unavailable"));
    if (!mcp.available && mcp.reason) hint(mcp.reason);
    if (mcpHealth?.error) hint(mcpHealth.error);
    const readOnly = !!mcp.read_only || typeof mcp.revision !== "string";
    if (readOnly) hint("Configuration is read-only in this environment.");
    const healthLabels = {disabled:"Disabled", blocked:"Blocked", ready:"Ready for testing", unavailable:"Unavailable"};
    for (const entry of mcpDraft) {
      const saved = (mcp.servers || []).find(server => server.id === entry.id);
      const isPersisted = () => (mcp.servers || []).some(server => server.id === entry.id && server.command === entry.command &&
        JSON.stringify(server.args || []) === entry.argsText && server.enabled === entry.enabled);
      const box = card(entry.id || t("New server"), "");
      box.dataset.mcpId = entry.id;
      const state = mcpHealth?.servers?.find(server => server.id === saved?.id);
      if (state && isPersisted()) {
        const detail = node("small",t("Saved configuration") + ": " + t(healthLabels[state.status] || "Unknown status") + (state.reason ? " · " + state.reason : ""));
        detail.className = "mcp-health";
        box.append(detail);
      }
      box.append(input("text", "Server ID", entry.id, v => entry.id = v),
        input("text", "Executable (absolute path)", entry.command, v => entry.command = v),
        input("textarea", "Arguments (JSON array)", entry.argsText, v => entry.argsText = v));
      const toggle = node("label", t("Enabled"));
      const check = document.createElement("input");
      check.type = "checkbox";
      check.checked = entry.enabled;
      check.onchange = () => entry.enabled = check.checked;
      toggle.append(check);
      box.append(toggle);
      if (readOnly) box.querySelectorAll("input,textarea").forEach(control => control.disabled = true);
      // A test is a distinct, explicit execution of a saved configuration.
      controls(box,
        action("Test saved server", () => {
          if (!isPersisted() || !entry.enabled) { notice = t("Save this server before testing it."); draw(); return; }
          const savedId = entry.id;
          const revision = mcp.revision;
          confirmAction(t("Run this saved executable to discover its tools?") + "\n" + entry.command + " " + entry.argsText, () => transact(async () => {
            const result = await api("/desktop/mcp/test", {method:"POST", body:{id:savedId,confirm:savedId,revision}});
            notice = t("Discovered tools") + ": " + (result.tools || []).length + "\n" + JSON.stringify(result.tools || [], null, 2);
          }));
        }, readOnly || !isPersisted() || !entry.enabled || !mcp.available),
        action("Remove server", () => { mcpDraft = mcpDraft.filter(s => s !== entry); draw(); }, readOnly));
    }
    const reload = () => { confirmation = null; mcp = mcpDraft = mcpHealth = null; loadError = notice = ""; draw(); };
    controls(body, action("Add server", () => { mcpDraft.push({id:"",command:"",argsText:"[]",enabled:false}); draw(); },readOnly),
      action("Refresh MCP configuration", () => confirmAction(t("Discard unsaved MCP changes and refresh the saved configuration?"), reload)),
      action("Save MCP configuration", () => {
        try {
          const servers = validateMcp();
          const revision = mcp.revision;
          const removed = (mcp.servers || []).filter(old=>!servers.some(server=>server.id===old.id)).map(old=>old.id);
          const detail = servers.map(server=>server.id + ": " + (server.enabled ? t("Enabled") : t("Disabled")) + " · " + server.command + " " + JSON.stringify(server.args)).join("\n");
          const removal = removed.length ? "\n" + t("Remove saved server configurations (executables are kept):") + "\n" + removed.join("\n") : "";
          confirmAction(t("Save these executable server configurations? Enabled servers may start when an agent runs.") + "\n" + detail + removal, () => transact(async () => {
            const changed = await api("/desktop/mcp", {method:"PUT",body:{servers,revision,confirmed_removals:removed}});
            adoptMcp(changed);
            notice = t("MCP configuration saved.");
          }));
        } catch (error) { notice = errorText(error); draw(); }
      },readOnly));
    hint("MCP changes are saved separately from appearance preferences.");
  }
  function usagePage() {
    if (!usage) return ensureExtra("usage");
    const fmt = value => value == null || !Number.isFinite(Number(value)) ? "—" : Number(value).toLocaleString(document.documentElement.lang);
    const usd = value => value == null || !Number.isFinite(Number(value)) ? "—" : new Intl.NumberFormat(document.documentElement.lang,{style:"currency",currency:"USD",maximumFractionDigits:8}).format(value);
    hint("Usage from retained local session records, not subscription quota or billing.");
    if (getConnections().some(p => p.auth_kind === "chatgpt_plan") &&
        document.body.classList.contains("desktop") && !document.body.classList.contains("android-native")) {
      const plan = card(t("ChatGPT plan usage"), t("Eligible usage shares the selected ChatGPT account’s plan and limits across apps."));
      const manage = node("a", t("Manage usage"));
      manage.href = "accordcode://connections/chatgpt/usage";
      controls(plan, manage);
    }
    const summary = node("section"); summary.className = "usage-summary";
    for (const [title,value] of [
      ["Sessions",fmt(usage.sessions)],["Requests",fmt(usage.requests)],
      ["Input tokens",fmt(usage.input_tokens)],["Output tokens",fmt(usage.output_tokens)],
      ["Reported input subtotal",fmt(usage.reported_input_tokens)],
      ["Reported output subtotal",fmt(usage.reported_output_tokens)],
      ["Requests without token reports",fmt(usage.unreported_requests)],
      ["Reported cached input",fmt(usage.reported_cached_input_tokens)],
      ["Local request bytes",fmt(usage.local_input_bytes)],["Local response characters",fmt(usage.local_output_chars)],
      ["Calculated cost",usd(usage.calculated_cost_usd)]
    ]) { const cell = node("section");cell.append(node("small",t(title)),node("strong",value));summary.append(cell); }
    body.append(summary);
    heading("Recent sessions");
    const table = node("section");table.className = "usage-table";
    const total = s => s.input_tokens != null && s.output_tokens != null ? Number(s.input_tokens)+Number(s.output_tokens) : null;
    const max = Math.max(1,...(usage.recent_sessions||[]).map(s=>total(s)??0));
    for (const session of usage.recent_sessions || []) {
      const tokens = total(session);
      const row = node("section");row.className="usage-row";row.title = session.id;
      const date = session.updated_at ? new Date(session.updated_at*1000).toLocaleDateString() : "—";
      const units = tokens != null ? fmt(tokens)+" "+t("tokens") :
        session.local_output_chars != null ? fmt(session.local_output_chars)+" "+t("characters") : t("Provider usage unavailable");
      row.append(node("strong", session.model||session.id),node("small",date+" · "+fmt(session.requests)+" "+t("Requests")+" · "+units));
      if (tokens != null) {
        const bar = node("progress");bar.value=tokens;bar.max=max;bar.setAttribute("aria-label",t("Tokens"));
        row.append(bar);
      }
      table.append(row);
    }
    if (!usage.recent_sessions?.length) hint("No recorded usage yet.");
    body.append(table);
    if (usage.note) hint(usage.note);
    controls(body,action("Refresh",()=>{usage=null;draw();}));
  }
  const extensionRequest = (route, body) => api("/desktop/extensions/" + route, {method:"POST", body});
  const catalogs = new Map();
  let marketSource = "local", marketQuery = "", manualOpen = false;

  async function editDocument(file) {
    const modal = node("dialog");
    modal.className = "document-editor";
    modal.setAttribute("aria-label",file.name);
    const title = node("strong", file.name);
    const label = node("small", file.origin + " · " + file.id);
    const content = node("textarea");
    content.spellcheck = false;
    content.setAttribute("aria-label", "Markdown");
    const status = node("output", t("Loading…"));
    let original, busy = false;
    const close = () => {
      if (!busy && (original === undefined || content.value === original.replace(/\r\n?/g,"\n") || window.confirm(t("Discard unsaved changes?")))) modal.close();
    };
    modal.oncancel = e => { e.preventDefault(); close(); };
    modal.onclose = () => modal.remove();
    const cancel = action("Cancel", close);
    const instruction = node("textarea");
    instruction.placeholder = t("Describe the changes you want");
    instruction.setAttribute("aria-label", instruction.placeholder);
    const agent = node("details");
    const preview = node("pre");
    const accept = action("Use suggestion", () => {
      content.value = preview.textContent;
      clearProposal();
      content.focus();
    });
    function clearProposal() {
      preview.textContent = "";
      preview.hidden = accept.hidden = true;
    }
    clearProposal();
    content.oninput = clearProposal;
    instruction.oninput = clearProposal;
    async function run(work) {
      if (busy) return;
      busy = true;
      status.textContent = t("Working…");
      content.readOnly = instruction.readOnly = saveFile.disabled = ask.disabled = accept.disabled = cancel.disabled = true;
      try { await work(); status.textContent = ""; }
      catch (error) { status.textContent = errorText(error); }
      finally {
        busy = false;
        content.readOnly = instruction.readOnly = saveFile.disabled = ask.disabled = accept.disabled = original === undefined;
        cancel.disabled = false;
      }
    }
    const ask = action("Send to agent", () => {
      if (!instruction.value.trim()) return instruction.focus();
      run(async () => {
        clearProposal();
        preview.textContent = await suggestEdit(file.name, content.value, instruction.value.trim());
        preview.hidden = accept.hidden = false;
        accept.scrollIntoView({block:"nearest"});
      });
    });
    const saveFile = action("Save file", () => run(async () => {
      const text = original.includes("\r\n") ? content.value.replaceAll("\n","\r\n") : content.value;
      if (text !== original) await extensionRequest("editor", {action:"save",id:file.id,original,content:text});
      modal.close();
      extensions = null;
      notice = t("File saved.") + " " + file.name;
      draw();
    }));
    agent.append(node("summary",t("Edit with agent")),node("small",t("Sends this file and your instructions to the selected model.") + " " + $("model-open").title), instruction, ask, preview, accept);
    modal.append(title,label,content,agent,status);
    controls(modal,cancel,saveFile);
    document.body.append(modal);
    modal.showModal();
    await run(async () => {
      const result = await extensionRequest("editor",{action:"read",id:file.id});
      original = result.content;
      content.value = original;
    });
  }

  function filterCards(container, placeholder) {
    const input = node("input");
    input.type = "search";
    input.placeholder = t(placeholder);
    input.className = "market-search";
    input.setAttribute("aria-label",input.placeholder);
    const empty = node("p",t("No matches"));
    empty.hidden = true;
    input.oninput = () => {
      const query = input.value.toLowerCase().trim();
      let count = 0;
      for (const card of container.children) {
        card.hidden = !card.textContent.toLowerCase().includes(query);
        if (!card.hidden) count++;
      }
      empty.hidden = count > 0;
    };
    body.append(input,container,empty);
    return input;
  }

  function marketplace(readOnly) {
    const sources = {local:t("On this device"),claude:"Claude Code",codex:"Codex",skills:"OpenAI Skills"};
    const bar = node("section");
    bar.className = "market-sources";
    for (const [source,label] of Object.entries({...sources,installed:t("Installed")})) {
      const button = action(label, () => {
        marketSource = source;
        marketQuery = notice = "";
        draw();
      });
      button.setAttribute("aria-pressed",String(source === marketSource));
      bar.append(button);
    }
    body.append(bar);
    if (!sources[marketSource]) return;
    const source = marketSource;
    const list = node("section");
    list.className = "market-list";
    const query = filterCards(list,"Search plugins and skills");
    query.value = marketQuery;
    query.addEventListener("input",()=>marketQuery=query.value);
    const progress = node("p",t("Loading…"));
    list.append(progress);
    if (!catalogs.has(source)) catalogs.set(source,extensionRequest("plugins",{action:"catalog",source}));
    catalogs.get(source).then(({items})=>{
      if (!list.isConnected) return;
      list.replaceChildren();
      if (!items.length && source === "local") {
        list.append(node("p",t("No local imports found. Choose a catalog above.")));
        return;
      }
      const names = new Set((extensions.plugins || []).map(p=>p.name));
      for (const item of items) {
        const box = node("article");
        box.className = "market-item";
        const title = node("strong", item.name);
        title.title = item.source;
        const description = node("p", item.description);
        description.title = item.description;
        const installed = names.has(item.name);
        const button = action(installed?"Installed":"Install", () => installPlugin(item.name,item.source),installed || readOnly);
        if (item.origin) box.append(node("small", item.origin));
        box.append(title,description,button);
        list.append(box);
      }
      query.oninput();
    }).catch(error=>{
      catalogs.delete(source);
      if (list.isConnected) list.replaceChildren(node("p",errorText(error)),action("Retry",draw));
    });
  }

  function installPlugin(name,source) {
    if (!name || !source) { notice = t("Enter a plugin name and source."); draw(); return; }
    confirmAction(t("Install this plugin as disabled? Review the source before enabling it.") + "\n" + name + " · " + source, () => transact(async () => {
      const result = await extensionRequest("plugins",{action:"install",name,source});
      marketSource = "installed";
      manualOpen = false;
      extensions = result.extensions;
      notice = result.message || "";
    }));
  }

  function listDocuments(render) {
    const marker = node("output");
    body.append(marker);
    extensionRequest("editor",{action:"list"}).then(({items})=>{
      if (marker.isConnected) render(items);
    }).catch(error=>marker.textContent=errorText(error));
  }

  function extensionPage() {
    if (!extensions) return ensureExtra("extensions");
    const agent = extensions.agent || {};
    const readOnly = !!agent.read_only;
    if (page === "agent") {
      hint("Global agent defaults apply to subsequent tasks. Project and model constraints still take precedence.");
      row("Effective reasoning effort", setText(agent.reasoning_effort));
      row("Configured context limit", setText(agent.context_window));
      let effort = agent.global_reasoning_effort || "auto";
      let windowSize = agent.global_context_window ?? agent.context_window;
      const label = node("label", t("Reasoning effort"));
      const select = document.createElement("select");
      select.name = "reasoning_effort";
      for (const [v,l] of [["auto","Auto"],["low","Low"],["medium","Medium"],["high","High"]]) select.add(new Option(t(l),v));
      select.value = effort;
      select.onchange = () => effort = select.value;
      select.disabled = readOnly;
      label.append(select); body.append(label);
      const size = input("number", "Context window (tokens)", windowSize, v => windowSize = v);
      size.querySelector("input").disabled = readOnly;
      body.append(size);
      controls(body, action("Save agent defaults", () => transact(async () => {
        const value = Number(windowSize);
        if (!Number.isSafeInteger(value) || value <= 0) throw Error(t("Enter a positive whole number of tokens."));
        extensions = await api("/desktop/extensions/agent", {method:"PUT",body:{reasoning_effort:effort,context_window:value}});
        notice = t("Agent defaults saved.");
      }),readOnly));
    } else if (page === "plugins") {
      marketplace(readOnly);
      if (marketSource === "installed") {
        controls(body,action("Refresh extensions",()=>{extensions=null;loadError=notice="";draw();}));
        const plugins = new Map();
        for (const plugin of extensions.plugins || []) {
          const box = card(plugin.name,plugin.summary);
          plugins.set(plugin.name,box);
          box.append(node("small", t(plugin.enabled ? "Enabled" : "Disabled")));
          controls(box, action(plugin.enabled ? "Disable plugin" : "Enable plugin", () => confirmAction(
            t(plugin.enabled ? "Disable this plugin?" : "Enable this plugin and its installed capabilities?") + " " + plugin.name, () => transact(async () => {
              const result = await extensionRequest("plugins",{action:plugin.enabled?"disable":"enable",name:plugin.name});
              extensions = result.extensions; notice = result.message || "";
            })),readOnly),
            action("Uninstall plugin", () => confirmAction(t("Remove this installed plugin and its imported files?") + "\n" + plugin.name, () => transact(async () => {
              const result = await extensionRequest("plugins",{action:"uninstall",name:plugin.name,confirm:plugin.name,revision:plugin.revision});
              extensions = result.extensions; notice = result.message || t("Plugin uninstalled.");
            })),readOnly || !plugin.removable || typeof plugin.revision !== "string"));
          if (plugin.enabled) box.append(node("small",t("Disable to edit files.")));
        }
        if (!plugins.size) hint("No plugins installed.");
        if (!readOnly && plugins.size) listDocuments(files=>{
          for (const file of files) {
            const box = plugins.get(file.plugin);
            if (!box || extensions.plugins.find(p=>p.name===file.plugin).enabled) continue;
            const button = action("Edit",()=>editDocument(file));
            button.textContent += " · " + file.name;
            button.title = file.id;
            box.append(button);
          }
        });
      }
      const manual = node("details");
      manual.className = "market-import";
      manual.open = manualOpen;
      manual.ontoggle = () => { if (manual.isConnected) manualOpen = manual.open; };
      manual.append(node("summary",t("Import from a path or URL")),
        input("text","Plugin name",pluginName,v=>pluginName=v),input("text","Plugin source",pluginSource,v=>pluginSource=v));
      controls(manual,action("Browse plugins", () => {
        const source=pluginSource.trim();
        if (!source) { notice = t("Enter a plugin source."); draw(); return; }
        confirmAction(t("Inspect this plugin source? Remote sources may be downloaded for inspection.")+"\n"+source,()=>transact(async()=>{
          const result=await extensionRequest("plugins",{action:"browse",source});
          extensions=result.extensions;notice=result.message||"";
        }));
      }),action("Install plugin",()=>installPlugin(pluginName.trim(),pluginSource.trim()),readOnly));
      body.append(manual);
      hint("Desktop imports Markdown-only plugins. New plugins start disabled. Only enable instructions from sources you trust.");
    } else if (page === "skills") {
      const library = node("section");
      library.className = "skill-library";
      const search = filterCards(library,"Search skills and commands");
      const skills = extensions.skills || [];
      const removable = skill => !!skill?.removable && typeof skill.id === "string" && typeof skill.revision === "string";
      const location = skill => (skill.scope === "workspace" ? t("Workspace skill") : t("Personal skill")) + (skill.location ? " · " + skill.location : "");
      const removalButton = skill => action("Delete skill", () => confirmAction(t("Delete only this SKILL.md? Other files in its folder will be kept.") + "\n" + skill.name + "\n" + location(skill), () => transact(async () => {
        const result = await extensionRequest("skills",{action:"delete",id:skill.id,confirm:skill.id,revision:skill.revision});
        if (!result.deleted) throw Error(t("Skill deletion was not confirmed."));
        extensions = null; notice = t("Skill deleted. Other resources preserved.");
      })),readOnly || !removable(skill));
      function showSkills(files) {
        library.replaceChildren();
        const active = new Set((extensions.plugins || []).filter(p=>p.enabled).map(p=>p.name));
        const matched = new Set();
        for (const file of files) {
          const skill = file.kind === "skill" && skills.find(s=>!matched.has(s) && (s.location ? s.scope === "user" && s.location === file.id : !removable(s) && s.name === file.name));
          if (skill) matched.add(skill);
          const box = card(file.name,[file.plugin || file.origin,file.kind === "command" ? t("Commands") : "SKILL.md",skill?.description,skill?.manual_only?t("Manual invocation only"):""].filter(Boolean).join(" · "));
          if (active.has(file.plugin)) box.append(node("small",t("Disable to edit files.")));
          else controls(box,action("Edit",()=>editDocument(file),readOnly),...(removable(skill)?[removalButton(skill)]:[]));
          library.append(box);
        }
        for (const skill of skills) if (!matched.has(skill)) {
          const box=card(skill.name, [skill.description,removable(skill)?location(skill):t("Managed skill"),skill.manual_only?t("Manual invocation only"):""].filter(Boolean).join(" · "));
          if (removable(skill)) controls(box,removalButton(skill));
          library.append(box);
        }
        search.oninput();
      }
      showSkills([]);
      if (!readOnly) listDocuments(showSkills);
      controls(body,action("Refresh extensions",()=>{extensions=null;loadError=notice="";draw();}));
      heading("Terminal commands");
      hint("Commands are listed for reference; terminal commands are not automatically executed by desktop chat.");
      for (const command of extensions.commands || []) card(command.name, command.description + " · " + t(command.kind === "built_in" ? "Built-in" : "Custom"));
    } else if (page === "hooks") {
      hint("Review configured tool hooks. Hook commands are not exposed here. Use the terminal to create hooks.");
      if (!extensions.hooks?.length) hint("No hooks configured.");
      for (const hook of extensions.hooks || []) {
        const box = card(hook.event, [hook.matcher,hook.timeout_ms!=null?hook.timeout_ms+" ms":""].filter(Boolean).join(" · "));
        controls(box,action("Remove hook", () => confirmAction(t("Remove this configured hook?"), () => transact(async () => {
          extensions = await api("/desktop/extensions/hooks", {method:"POST",body:{action:"remove",index:hook.index,confirm:true,revision:extensions.hooks_revision}});
          notice = t("Hook removed.");
        })),readOnly));
      }
    }
    if (readOnly && page !== "skills") hint("Configuration is read-only in this environment.");
    if (extensions.note && page !== "plugins") hint(extensions.note);
  }

  function node(tag, text) {
    const element = document.createElement(tag);
    element.textContent = text;
    return element;
  }

  function group(title) {
    if (title) {
      const heading = node("h3", t(title));
      heading.className = "setting-group-title";
      body.append(heading);
    }
    const list = node("section");
    list.className = "setting-group";
    body.append(list);
    return list;
  }

  function row(title, value) {
    let list = body.lastElementChild;
    if (!list?.classList.contains("setting-group") || !list.dataset.readonly) {
      list = group();
      list.dataset.readonly = "true";
    }
    const line = node("div");
    line.className = "setting-row";
    const info = node("span");
    info.className = "setting-info";
    const text = node("strong", t(title));
    text.className = "setting-title";
    info.append(text);
    line.append(info, node("span", value));
    list.append(line);
  }

  function draw() {
    const query = search.value.trim().toLowerCase();
    const matches = Object.keys(pages).filter(key => {
      const labels = [pages[key], ...(fields[key] || []).map(field => field[1]), ...(fieldGroups[key] || []).map(g => g[0]), ...(extraSearch[key] || [])];
      return labels.some(label => t(label).toLowerCase().includes(query));
    });
    if (!matches.includes(page)) page = matches[0];
    nav.replaceChildren();
    body.replaceChildren();
    for (const key of matches) {
      const button = node("button", t(pages[key]));
      button.prepend(navigationIcon(key));
      button.dataset.page = key;
      button.setAttribute("aria-current", String(page === key));
      button.onclick = () => { page = key; loadError = ""; confirmation = null; notice = ""; draw(); nav.querySelector('[aria-current=true]').focus(); };
      nav.append(button);
    }
    if (!page) return body.append(node("p", t("No matches")));
    body.append(node("h2", t(pages[page])));
    for (const [groupTitle, keys] of fieldGroups[page] || []) {
      const supported = keys.map(key => fields[page].find(field => field[0] === key)).filter(field =>
        field && field[0] in draft && !(field[0] === "theme" && document.body.classList.contains("android-app")));
      if (!supported.length) continue;
      const list = group(groupTitle);
      for (const [key, title, choices] of supported) {
        const label = node("label");
        label.className = "setting-row";
        const info = node("span");
        info.className = "setting-info";
        const titleNode = node("strong",t(title));
        titleNode.className = "setting-title";
        titleNode.id = "setting-title-" + key;
        info.append(titleNode);
        if (descriptions[key]) {
          const desc = node("small",t(descriptions[key]));
          desc.className="setting-description visually-hidden";
          desc.id = "setting-description-" + key;
          label.title = t(descriptions[key]);
          info.append(desc);
        }
        label.append(info);
        const input = document.createElement(choices ? "select" : "input");
        input.name = key;
        input.setAttribute("aria-labelledby", "setting-title-" + key);
        if (descriptions[key]) input.setAttribute("aria-describedby", "setting-description-" + key);
        if (choices) {
          for (const [value, name] of Object.entries(choices)) input.add(new Option(t(name), value));
          input.value = draft[key];
        } else {
          input.type = "checkbox";
          input.checked = draft[key];
        }
        input.onchange = () => {
          draft[key] = !choices ? input.checked : ["font_size","code_font_size"].includes(key) ? Number(input.value) : input.value;
        };
        label.append(input);
        list.append(label);
      }
    }
    if (confirmation) {
      const pending = confirmation;
      const box = card(t("Confirm action"), pending.text);
      box.classList.add("settings-confirm");
      controls(box,action("Cancel",()=>{ confirmation=null;draw(); }),action("Confirm",pending.run));
      return;
    }
    if (page === "mcp" || page === "usage" || page === "devices" || extensionPages.has(page)) {
      if (loadError) {
        hint(loadError);
        controls(body,action("Retry",()=>{loadError="";draw();}));
      } else {
        if (page === "mcp") mcpPage(); else if (page === "usage") usagePage(); else if (page === "devices") devicePage(); else extensionPage();
        if (loading) hint("Loading…");
      }
      if (notice) {
        const result = node("pre",notice);
        result.className = "settings-result";
        result.setAttribute("role","status");
        body.append(result);
      }
    }
    if (page === "work") hint("Changes to these preferences apply after saving.");
    if (page === "trust") {
      row("Folder", current.workspace);
      row("Local instructions", t((workspaceInfo?.trusted ?? current.trusted) ? "Trusted" : "Disabled"));
      row("Sandbox", workspaceInfo?.sandbox ?? current.sandbox);
      if (!workspaceInfo) {
        if (loadError) { hint(loadError); controls(body,action("Retry",()=>{loadError="";draw();})); }
        else { ensureExtra("workspace"); hint("Loading…"); }
      } else {
        row("Network",t(workspaceInfo.no_network?"Disabled":"Available"));
        controls(body,action("Trust current folder",()=>confirmAction(t("Trust this folder and its descendants? Local instructions, hooks and approved executable tools may become active.")+"\n"+workspaceInfo.workspace,()=>transact(async()=>{
          workspaceInfo=await api("/desktop/workspace",{method:"POST",body:{trust:true}});
          current.trusted=workspaceInfo.trusted; mcp=mcpHealth=extensions=null;
          await refreshWorkspace();notice=t("Folder trusted.");
        })),workspaceInfo.trusted));
        if (notice) hint(notice);
      }
      row("Tool approvals", t("Required in write mode"));
      hint("Plan mode is read-only. Write mode requires confirmation. Local instructions and executable extensions do not grant extra permissions.");
    } else if (page === "connections") {
      const profiles = getConnections();
      const native = document.body.classList.contains("android-native");
      const desktop = document.body.classList.contains("desktop") && !native;
      function link(label, route) {
        const a = node("a", t(label));
        a.href = "accordcode://" + route;
        a.onclick = () => dialog.close();
        return a;
      }
      const tools = node("section");
      tools.className = "connection-tools";
      if (desktop) tools.append(link("Continue with ChatGPT", "connections/chatgpt"), link("Add API connection", "connections/new"), link("Sign in with OpenRouter", "connections/oauth"), link("Provider accounts (native clients)", "clients"));
      else if (native) tools.append(link("Manage connections…", "connections"));
      else hint("Manage API connections in the terminal with /connections.");
      body.append(tools);
      if (desktop) hint("Eligible usage shares the selected ChatGPT account’s plan and limits across apps.");
      if (notice) hint(notice);
      if (!profiles.length) hint("No connection");
      for (const profile of profiles) {
        const path = "/desktop/connections/" + encodeURIComponent(profile.id);
        const box = card(profile.name);
        box.classList.add("connection-card");
        const title = box.firstChild;
        if (profile.active) title.append(node("small", t("Default")));
        const chatgpt = profile.auth_kind === "chatgpt_plan";
        const protocol = {
          open_ai_chat_completions: "OpenAI Chat Completions",
          open_ai_responses: "OpenAI Responses",
          anthropic_messages: "Anthropic Messages",
        }[profile.protocol] || profile.protocol;
        const meta = node("div", (chatgpt ? t("ChatGPT plan") : protocol) + " · ");
        meta.append(node("code", chatgpt && profile.signed_in === false ? t("Signed out") : profile.default_model || "—"));
        box.append(meta);
        const test = action("Check models", async () => {
          test.disabled = true;
          result.textContent = t("Checking…");
          try {
            const data = await api(path + "/test", {method:"POST"});
            result.textContent = data.ok ? t("Models available") :
              data.missing_models?.length ? t("Missing models") + " · " + data.missing_models.join(", ") :
              t("Check failed") + " · " + data.code;
            // In particular, a ChatGPT account saved before its catalog could
            // load should become usable here as soon as the retry succeeds.
            if (data.ok && chatgpt) await refreshModels();
          } catch (error) { result.textContent = errorText(error); }
          finally { test.disabled = false; }
        });
        const result = node("output");
        const buttons = chatgpt && profile.signed_in === false ? [] : [test];
        if (!profile.active && (!chatgpt || profile.signed_in !== false)) buttons.push(action("Make default", () => transact(async () => {
          await api(path + "/activate", {method:"POST"});
          await refreshModels(true);
        })));
        if (chatgpt && desktop && /^[a-f0-9]{32}$/.test(profile.id)) {
          buttons.push(link(profile.signed_in === false ? "Continue with ChatGPT" : "Sign in again", "connections/chatgpt/reauth/" + profile.id));
          if (profile.signed_in !== false) buttons.push(link("Sign out", "connections/chatgpt/signout/" + profile.id));
          buttons.push(link("Manage usage", "connections/chatgpt/usage"));
        }
        controls(box, ...buttons);
        box.append(result);
      }
    } else if (page === "help") {
      row("New task", "Ctrl + N");
      row("Search tasks", "Ctrl + K");
      row("Open first result", "Enter · " + t("In task search"));
      row("Settings", "Ctrl + ,");
      row("Send", "Ctrl + Enter");
      row("New line", "Shift + Enter");
      row("Stop", "Esc");
    }
    body.scrollTop = 0;
  }

  let opening = false;
  async function open(key) {
    if (dialog.open || opening || !pages[key]) return;
    if (document.querySelector("#profile").hidden) return; // Admin entry only.
    $("account-menu").hidePopover?.();
    $("account-menu").classList.remove("fallback-open");
    $("profile").setAttribute("aria-expanded","false");
    if (!current) {
      opening = true;
      try { accept(await api(endpoint)); }
      catch (error) {
        nav.replaceChildren();
        body.replaceChildren(node("h3", t("Settings unavailable")), node("p", errorText(error)));
        const retry = action("Retry", () => { dialog.close(); open(key); });
        body.append(retry);
        status.textContent = t("Could not load settings");
        save.disabled = true;
        dialog.showModal();
        return;
      } finally { opening = false; }
    }
    save.disabled = false;
    draft = {...current.preferences};
    page = key;
    epoch++; loading=null;
    pluginName=pluginSource=marketQuery="";
    marketSource="local"; manualOpen=false; catalogs.clear();
    workspaceInfo = usage = extensions = mcp = mcpDraft = mcpHealth = devices = pairing = null; loadError = notice = ""; confirmation = null;
    status.textContent = search.value = "";
    draw();
    dialog.showModal();
    search.focus();
  }
  function accept(data) {
    current = data;
    $("profile").hidden = false;
    if ($("plugins-open")) $("plugins-open").hidden = false;
    document.querySelectorAll("#account-menu [data-page=plugins], #account-menu [data-page=usage], #usage-open").forEach(button=>button.hidden=false);
    $("username").textContent = $("account-label").textContent = data.username;
    $("initial").textContent = [...data.username][0]?.toUpperCase() || "A";
    apply(data.preferences);
  }
  document.querySelectorAll("#account-menu [data-page], #plugins-open, #usage-open, #settings-direct, #settings-fallback").forEach(button => {
    button.onclick = () => open(button.dataset.page);
  });
  search.oninput = () => { confirmation=null; loadError=""; draw(); };
  $("settings-close").onclick = $("settings-cancel").onclick = () => dialog.close();
  dialog.oncancel = event => { if (saving) event.preventDefault(); };
  dialog.addEventListener("close", () => { if (dialog.open) return; pairing = null; epoch++; loading = null; body.replaceChildren(); });
  save.onclick = async () => {
    if (saving) return;
    saving = true;
    dialog.inert = true;
    status.textContent = t("Saving…");
    try {
      accept(await api(endpoint, {method: "PUT", body: draft}));
      dialog.close();
    } catch (error) {
      status.textContent = `${t("Save failed")}: ${error.message}`;
    } finally {
      dialog.inert = saving = false;
    }
  };
  return async () => {
    current = null;
    accept(await api(endpoint));
  };
}
