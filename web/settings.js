// Preferences are edited as a draft. Only apply the server's confirmed values.
function createSettings(api, apply, getConnections, refreshWorkspace = () => {}) {
  const $ = id => document.getElementById(id);
  const dialog = $("settings");
  const search = $("settings-search");
  const nav = $("settings-nav");
  const body = $("settings-body");
  const save = $("settings-save");
  const status = $("save-status");
  const t = window.uiText;
  const endpoint = "/desktop/preferences";
  const pages = {work: "General", appearance: "Appearance", agent: "Agent & models", usage:"Usage", connections: "Connections", devices: "Paired devices", mcp: "MCP servers", plugins: "Plugins", skills: "Skills & commands", hooks: "Hooks", trust: "Security & trust", help: "Shortcuts"};
  const extraSearch = {
    agent: ["Reasoning effort", "Context window"],
    usage:["Input tokens","Output tokens","Cost","Requests"],
    devices:["Pair phone","Pairing code","Read-only access","Confirm edits","Revoke device"],
    mcp: ["Add server", "Test server", "Command", "Arguments"],
    plugins: ["Browse plugins", "Install plugin"],
    skills: ["Skills", "Commands"],
    hooks: ["Tool hooks", "Remove hook"],
    trust: ["Sandbox", "Tool approvals", "Local instructions"],
    help: ["Help", "Search tasks", "Send"],
  };
  const fields = {
    work: [
      ["send_enter", "Send with Enter"],
      ["show_environment", "Show environment in wide windows"],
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
  const descriptions = {
    default_mode:"Choose whether a new task starts in read-only planning or confirm-edits mode.",
    send_enter:"Send a message with Enter; Shift+Enter inserts a new line.",
    show_environment:"Show project and context information beside a conversation.",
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
  let workspaceInfo, usage, extensions, mcp, mcpDraft, devices, pairing, loading = null, loadError = "", notice = "", confirmation = null;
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
        mcp = data;
        mcpDraft = clone(data.servers || []).map(s => ({...s, argsText: JSON.stringify(s.args || [])}));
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
    for (const entry of mcpDraft) {
      const box = card(entry.id || t("New server"), "");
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
      const isPersisted = () => (mcp.servers || []).some(s => s.id === entry.id && s.command === entry.command &&
        JSON.stringify(s.args || []) === entry.argsText && s.enabled === entry.enabled);
      // Test uses the saved configuration only: it must never silently run an unsaved executable.
      controls(box,
        action("Test saved server", () => {
          if (!isPersisted()) { notice = t("Save this server before testing it."); draw(); return; }
          const savedId = entry.id;
          confirmAction(t("Run this saved executable to discover its tools?") + "\n" + entry.command + " " + entry.argsText, () => transact(async () => {
          const result = await api("/desktop/mcp/test", {method:"POST", body:{id:savedId}});
          notice = t("Discovered tools") + ": " + (result.tools || []).length + "\n" + JSON.stringify(result.tools || [], null, 2);
        })); }, !isPersisted() || !mcp.available),
        action("Remove server", () => { mcpDraft = mcpDraft.filter(s => s !== entry); draw(); }));
    }
    controls(body, action("Add server", () => { mcpDraft.push({id:"",command:"",argsText:"[]",enabled:false}); draw(); }),
      action("Save MCP configuration", () => {
        try {
          const servers = validateMcp();
          confirmAction(t("Save these executable server configurations? Enabled servers may start when an agent runs.") + "\n" + servers.map(s=>s.id + ": " + (s.enabled ? t("Enabled") : t("Disabled")) + " · " + s.command).join("\n"), () => transact(async () => {
            mcp = await api("/desktop/mcp", {method:"PUT",body:{servers}});
            mcpDraft = clone(mcp.servers || []).map(s => ({...s,argsText:JSON.stringify(s.args || [])}));
            notice = t("MCP configuration saved.");
          }));
        } catch (error) { notice = errorText(error); draw(); }
      }));
    hint("MCP changes are saved separately from appearance preferences.");
  }
  function usagePage() {
    if (!usage) return ensureExtra("usage");
    const fmt = value => value == null ? "—" : Number(value).toLocaleString(document.documentElement.lang);
    const usd = value => value == null ? "—" : new Intl.NumberFormat(document.documentElement.lang,{style:"currency",currency:"USD",maximumFractionDigits:4}).format(value);
    hint("Usage from retained local session records, not subscription quota or billing.");
    const summary = node("section"); summary.className = "usage-summary";
    for (const [title,value] of [
      ["Sessions",fmt(usage.sessions)],["Requests",fmt(usage.requests)],["Input tokens",fmt(usage.input_tokens)],
      ["Output tokens",fmt(usage.output_tokens)],["Cached input",fmt(usage.cached_input_tokens)],
      ["Known cost",usd(usage.known_cost_usd)],["Unknown-cost requests",fmt(usage.unknown_cost_requests)],
      ["Estimated requests",fmt(usage.estimated_requests)]
    ]) { const cell = node("section");cell.append(node("small",t(title)),node("strong",value));summary.append(cell); }
    body.append(summary);
    heading("Recent sessions");
    const table = node("section");table.className = "usage-table";
    const max = Math.max(1,...(usage.recent_sessions||[]).map(s=> Number(s.input_tokens||0)+Number(s.output_tokens||0)));
    for (const session of usage.recent_sessions || []) {
      const tokens = Number(session.input_tokens||0)+Number(session.output_tokens||0);
      const row = node("section");row.className="usage-row";row.title = session.id;
      const date = session.updated_at ? new Date(session.updated_at*1000).toLocaleDateString() : "—";
      row.append(node("strong", session.model||session.id),node("small",date+" · "+fmt(session.requests)+" "+t("Requests")+" · "+fmt(tokens)+" "+t("tokens")));
      const bar = node("progress");bar.value=tokens;bar.max=max;bar.setAttribute("aria-label",t("Tokens"));
      row.append(bar);table.append(row);
    }
    if (!usage.recent_sessions?.length) hint("No recorded usage yet.");
    body.append(table);
    if (usage.note) hint(usage.note);
    controls(body,action("Refresh",()=>{usage=null;draw();}));
  }
  function extensionPage() {
    if (!extensions) return ensureExtra("extensions");
    const agent = extensions.agent || {};
    const readOnly = !!agent.read_only;
    if (page === "agent") {
      hint("Global agent defaults apply to subsequent tasks. Project and model constraints still take precedence.");
      row("Effective reasoning effort", setText(agent.reasoning_effort));
      row("Effective context window", setText(agent.context_window));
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
      hint("Desktop imports Markdown-only plugins. New plugins start disabled. Only enable instructions from sources you trust.");
      for (const plugin of extensions.plugins || []) {
        const box = card(plugin.name, plugin.summary);
        box.append(node("p", t(plugin.enabled ? "Enabled" : "Disabled")));
        controls(box, action(plugin.enabled ? "Disable plugin" : "Enable plugin", () => confirmAction(
          t(plugin.enabled ? "Disable this plugin?" : "Enable this plugin and its installed capabilities?") + " " + plugin.name, () => transact(async () => {
            const result = await api("/desktop/extensions/plugins", {method:"POST",body:{action:plugin.enabled?"disable":"enable",name:plugin.name}});
            extensions = result.extensions; notice = result.message || "";
          })),readOnly));
      }
      if (!extensions.plugins?.length) hint("No plugins installed.");
      body.append(input("text","Plugin name",pluginName,v=>pluginName=v),input("text","Plugin source",pluginSource,v=>pluginSource=v));
      controls(body,action("Browse plugins", () => {
        const source=pluginSource;
        if (!source.trim()) { notice = t("Enter a plugin source."); draw(); return; }
        confirmAction(t("Inspect this plugin source? Remote sources may be downloaded for inspection.")+"\n"+source,()=>transact(async()=>{
          const result=await api("/desktop/extensions/plugins",{method:"POST",body:{action:"browse",source:source.trim()}});
          extensions=result.extensions;notice=result.message||"";
        }));
      }),action("Install plugin", () => {
        const name=pluginName, source=pluginSource;
        if (!name.trim() || !source.trim()) { notice = t("Enter a plugin name and source."); draw(); return; }
        confirmAction(t("Install this plugin as disabled? Review the source before enabling it.") + "\n" + name + " · " + source, () => transact(async () => {
          const result = await api("/desktop/extensions/plugins", {method:"POST",body:{action:"install",name:name.trim(),source:source.trim()}});
          extensions = result.extensions; notice = result.message || "";
        }));
      },readOnly));
    } else if (page === "skills") {
      heading("Skills");
      if (!extensions.skills?.length) hint("No skills discovered.");
      for (const skill of extensions.skills || []) card(skill.name, [skill.description,skill.scope,skill.manual_only?t("Manual invocation only"):""].filter(Boolean).join(" · "));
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
    if (extensions.note) hint(extensions.note);
  }

  function node(tag, text) {
    const element = document.createElement(tag);
    element.textContent = text;
    return element;
  }

  function row(title, value) {
    const line = node("div", t(title));
    line.append(node("span", value));
    body.append(line);
  }

  function draw() {
    const query = search.value.trim().toLowerCase();
    const matches = Object.keys(pages).filter(key => {
      const labels = [pages[key], ...(fields[key] || []).map(field => field[1]), ...(extraSearch[key] || [])];
      return labels.some(label => t(label).toLowerCase().includes(query));
    });
    if (!matches.includes(page)) page = matches[0];
    nav.replaceChildren();
    body.replaceChildren();
    for (const key of matches) {
      const button = node("button", t(pages[key]));
      button.dataset.page = key;
      button.setAttribute("aria-current", String(page === key));
      button.onclick = () => { page = key; loadError = ""; confirmation = null; notice = ""; draw(); nav.querySelector('[aria-current=true]').focus(); };
      nav.append(button);
    }
    if (!page) return body.append(node("p", t("No matches")));
    body.append(node("h2", t(pages[page])));
    for (const [key, title, choices] of fields[page] || []) {
      if (key === "theme" && document.body.classList.contains("android-app")) continue;
      if (!(key in draft)) continue; // Older server: do not invent unsupported preferences.
      const label = node("label");
      label.className = "setting-row";
      const info = node("span");
      info.className = "setting-info";
      const titleNode = node("strong",t(title));
      titleNode.className = "setting-title";
      info.append(titleNode);
      if (descriptions[key]) {
        const desc = node("small",t(descriptions[key]));
        desc.className="setting-description";
        info.append(desc);
      }
      label.append(info);
      const input = document.createElement(choices ? "select" : "input");
      input.name = key;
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
      body.append(label);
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
          current.trusted=workspaceInfo.trusted; mcp=extensions=null;
          await refreshWorkspace();notice=t("Folder trusted.");
        })),workspaceInfo.trusted));
        if (notice) hint(notice);
      }
      row("Tool approvals", t("Required in write mode"));
      hint("Plan mode is read-only. Write mode requires confirmation. Local instructions and executable extensions do not grant extra permissions.");
    } else if (page === "connections") {
      const profiles = getConnections();
      if (!profiles.length) body.append(node("p", t("No connection")));
      for (const profile of profiles) {
        const line = node("div", profile.name);
        line.append(node("span", profile.default_model || profile.protocol));
        body.append(line);
      }
      if ((document.body.classList.contains("desktop") || document.body.classList.contains("android-native"))) {
        const manage = node("a", t("Manage connections…"));
        manage.href = "accordcode://connections";
        manage.onclick = () => dialog.close();
        body.append(manage);
      } else body.append(node("p", t("Manage API connections in the terminal with /connections.")));
    } else if (page === "help") {
      row("New task", "Ctrl + N");
      row("Search tasks", "Ctrl + K");
      row("Open first result", "Enter · " + t("In task search"));
      row("Settings", "Ctrl + ,");
      row("Send", "Ctrl + Enter");
      row("New line", "Shift + Enter");
      row("Stop", "Esc");
      body.append(node("p", t("Start Council in a new task. Continue a previous review from its saved history.")));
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
    pluginName=pluginSource="";
    workspaceInfo = usage = extensions = mcp = mcpDraft = devices = pairing = null; loadError = notice = ""; confirmation = null;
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
  dialog.addEventListener("close", () => { pairing = null; epoch++; loading = null; body.replaceChildren(); });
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
