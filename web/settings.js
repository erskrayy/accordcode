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
  const pages = {work: "General", appearance: "Appearance", agent: "Agent & models", usage:"Usage", connections: "Connections", import: "Import settings", devices: "Paired devices", mcp: "MCP servers", plugins: "Marketplace", skills: "Skills", commands: "Commands", hooks: "Hooks", trust: "Security & trust", browser: "Browser", notifications: "Notifications", help: "Shortcuts", workspace:"Workspace"};
  const extraSearch = {
    agent: ["Reasoning effort", "Context window"],
    usage:["Input tokens","Output tokens","Cost","Requests"],
    connections:["API", "OpenRouter", "OAuth", "Provider accounts", "Native clients", "Check models"],
    import:["Claude Code","Codex","Antigravity","Import settings","Instructions"],
    devices:["Pair phone","Pairing code","Read-only access","Confirm edits","Revoke device"],
    mcp: ["Add server", "Test server", "Command", "Arguments", "Remove server", "Refresh MCP configuration"],
    plugins: ["Plugins","Claude Code","Codex","Browse plugins", "Install plugin", "Uninstall plugin"],
    skills: ["Skills", "Delete skill"],
    commands: ["Custom commands", "Terminal commands"],
    hooks: ["Tool hooks", "Remove hook"],
    browser: ["Browser", "Default link destination", "Clear browser session", "Downloads", "Public HTTPS"],
    notifications: ["Agent notifications", "Notification sound", "Sound volume", "System notification settings"],
    trust: ["Sandbox", "Tool approvals", "Local instructions", "Allowed rules", "Denied rules", "Tool network"],
    help: ["Help", "Search tasks", "Send", "Task navigation", "Previous task", "Next task", "Toggle sidebar", "Toggle task details", "Select model", "Focus composer", "Previous prompt", "Next prompt", "Zoom in", "Zoom out", "Reset zoom"],
  };
  const fields = {
    work: [
      ["send_enter", "Send with Enter"],
      ["show_environment", "Show task details in wide windows"],
    ],
    appearance: [
      ["language", "Language", {en: "English", ru: "Русский"}],
      ["theme", "Theme", {system:"System",dark: "Dark",glass:"Dark glass",midnight:"Midnight",oled:"OLED black",dim:"Dim",light:"Light"}],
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
    import: "M3 12v5h14v-5M10 2v10m-4-4 4 4 4-4",
    devices: "M6 2h8v16H6zM9 15h2",
    mcp: "M4 3h12v5H4zM4 12h12v5H4zM7 5.5h0m0 9h0",
    plugins: "M3 3h6v6H3zM11 3h6v6h-6zM3 11h6v6H3zM14 11v6m-3-3h6",
    skills: "M4 2h9l3 3v13H4zM13 2v4h3M7 10h6m-6 4h6",
    commands: "M3 5h14v10H3zM6 8l3 2-3 2m4 0h4",
    hooks: "M4 4l-2 2 2 2m12 4 2 2-2 2M10 3v11m-3-2 3 3 3-3",
    browser: "M2 10a8 8 0 1 0 16 0 8 8 0 0 0-16 0M2 10h16M10 2a12 12 0 0 1 0 16M10 2a12 12 0 0 0 0 16",
    notifications: "M4 13h12l-2-3V7a4 4 0 0 0-8 0v3zM8 16a2 2 0 0 0 4 0M10 2v1",
    workspace:"M2 5h6l2 3h8v9H2z",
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
  let workspaceInfo, usage, extensions, mcp, mcpDraft, mcpHealth, devices, pairing, connectionDetails, loading = null, loadError = "", notice = "", confirmation = null;
  let pluginName="", pluginSource="", epoch=0;
  const extensionPages = new Set(["agent", "plugins", "skills", "commands", "hooks"]);

  // The importer never reads arbitrary paths or sends a configuration file to a
  // model. The local backend returns only allowlisted, reviewable candidates.
  let importSource="codex", importScope="user", importInstructions=false, importPreview=null;
  let importSelected=new Set();
  const importRu={
    "Import settings":"Импорт настроек",
    "Import from":"Импорт из",
    "Personal configuration":"Личные настройки",
    "Current workspace":"Текущий проект",
    "Source scope":"Источник",
    "Include standalone instructions for review":"Показать файлы инструкций для отдельной проверки",
    "Preview import":"Предпросмотр импорта",
    "Select only the settings you want to apply. Nothing is imported automatically.":"Отметь только нужные настройки. Ничего не импортируется автоматически.",
    "Local documented configuration only; no accounts, credentials, permissions, hooks or MCP commands.":"Только документированные локальные настройки; аккаунты, ключи, разрешения, хуки и команды MCP не копируются.",
    "Antigravity CLI settings and standalone rules only. Desktop/IDE account state is not supported.":"Только настройки Antigravity CLI и отдельные правила. Состояние аккаунтов Desktop/IDE не переносится.",
    "Sources":"Источники",
    "Available changes":"Доступные изменения",
    "Current":"Сейчас",
    "Proposed":"Предлагается",
    "Not eligible":"Недоступно",
    "Apply selected":"Применить выбранное",
    "No supported settings found in this source.":"В источнике не найдены поддерживаемые настройки.",
    "Review the full instruction text before selecting. It may affect future trusted tasks; importing never trusts a directory or grants permissions.":"Проверь весь текст инструкции. Он может влиять на будущие задачи в доверенных папках; импорт не меняет доверие и разрешения.",
    "Confirm these exact local changes? Source files and security policy will not be modified.":"Подтвердить именно эти локальные изменения? Исходные файлы и политика безопасности не изменятся.",
    "Selected settings imported":"Выбранные настройки импортированы",
    "Nothing was applied":"Ничего не применено",
    "Failed":"Не удалось",
    "read":"Прочитан", "missing":"Не найден", "blocked":"Заблокирован", "invalid":"Ошибочный формат",
    "Reasoning effort":"Уровень рассуждений", "Context limit":"Лимит контекста",
    "Default model":"Модель по умолчанию", "Theme":"Тема", "Conversation detail":"Детализация диалога",
    "Startup mode":"Режим запуска", "Instructions (review required)":"Инструкции (требуется проверка)",
    "Already matches":"Уже совпадает",
    "Append to existing file":"Дополнить текущий файл", "Create new file":"Создать файл",
    "Read-only workspace":"Проект только для чтения",
    "Reasoning effort not supported by this AccordCode build":"Этот уровень не поддерживается сборкой AccordCode",
    "Exact model ID not configured in the active API connection; account and provider are unchanged":"Такого точного ID нет в активном API-подключении; аккаунт и провайдер не меняются",
    "Project model defaults are not supported":"Настройки модели на уровне проекта не поддерживаются",
    "Automatic or permission-changing modes are not imported":"Автоматические режимы и изменения разрешений не переносятся",
    "Credential-like or unsafe control content detected; not shown or imported":"Найдены признаки учётных данных или управляющих символов; текст скрыт и не импортируется",
    "Already present or already read by AccordCode in trusted projects":"Уже есть либо уже читается AccordCode в доверенных проектах",
    "Append only after reviewing the entire text; no trust or permission grant":"Добавление только после полной проверки текста; доверие и разрешения не меняются",
    "AccordCode global agent defaults":"Глобальные настройки агента AccordCode",
    "AccordCode desktop preference":"Настройки интерфейса AccordCode",
    "Active API connection":"Активное API-подключение",
  };
  const it = value => document.documentElement.lang==="ru" ? (importRu[value] || t(value)) : t(value);
  function importReset(){importPreview=null;importSelected=new Set();confirmation=null;notice="";}
  function importSelect(label, choices, selected, change){
    const wrapper=node("label",it(label));wrapper.className="settings-field";
    const field=document.createElement("select");field.setAttribute("aria-label",it(label));
    for(const [key,name] of choices)field.add(new Option(it(name),key));
    field.value=selected;field.onchange=()=>{change(field.value);importReset();draw();};
    wrapper.append(field);return wrapper;
  }
  function importPage(){
    const intro=card(it("Import settings"),it("Local documented configuration only; no accounts, credentials, permissions, hooks or MCP commands."));
    intro.append(importSelect("Import from",[["codex","Codex"],["claude","Claude Code"],["antigravity","Antigravity"]],importSource,v=>importSource=v));
    intro.append(importSelect("Source scope",[["user","Personal configuration"],["workspace","Current workspace"]],importScope,v=>importScope=v));
    if(importSource==="antigravity")intro.append(node("small",it("Antigravity CLI settings and standalone rules only. Desktop/IDE account state is not supported.")));
    const rule=node("label",it("Include standalone instructions for review"));rule.className="setting-row";
    const toggle=document.createElement("input");toggle.type="checkbox";toggle.checked=importInstructions;
    toggle.setAttribute("aria-label",it("Include standalone instructions for review"));
    toggle.onchange=()=>{importInstructions=toggle.checked;importReset();draw();};rule.append(toggle);intro.append(rule);
    const request=()=>({source:importSource,scope:importScope,include_instructions:importInstructions});
    const preview=action("Preview import",()=>transact(async()=>{
      importPreview=null;importSelected=new Set();
      importPreview=await api("/desktop/settings-import/preview",{method:"POST",body:request()});
    }));
    preview.textContent=it("Preview import");controls(intro,preview);
    if(notice){const result=node("pre",notice);result.className="settings-result";result.setAttribute("role","status");body.append(result);}
    if(!importPreview)return;
    const sourceBox=card(it("Sources"));
    for(const file of importPreview.files||[]){
      const line=node("div");line.className="setting-row";
      line.append(node("code",String(file.path)),node("span",it(file.status)));
      sourceBox.append(line);
    }
    const items=Array.isArray(importPreview.items)?importPreview.items:[];
    if(!items.length){body.append(node("p",it("No supported settings found in this source.")));return;}
    body.append(node("h3",it("Available changes")),node("p",it("Select only the settings you want to apply. Nothing is imported automatically.")));
    let applyButton;
    const changed=()=>{if(applyButton)applyButton.disabled=importSelected.size===0||saving;};
    for(const item of items){
      const box=card(it(item.title));
      const source=node("small",String(item.source)+" → "+it(String(item.target)));box.append(source);
      const check=document.createElement("input");check.type="checkbox";check.checked=importSelected.has(item.id);check.disabled=!item.available;
      check.setAttribute("aria-label",it(item.title)+" · "+String(item.source));
      check.onchange=()=>{if(check.checked)importSelected.add(item.id);else importSelected.delete(item.id);changed();};
      const currentValue=item.current==null?"—":it(String(item.current));
      if(String(item.id).startsWith("instruction_")){
        const label=node("label",it("Review the full instruction text before selecting. It may affect future trusted tasks; importing never trusts a directory or grants permissions."));
        label.className="setting-row";label.append(check);box.append(label);
        box.append(node("small",currentValue));
        if(typeof item.value==="string"){
          const text=node("pre",item.value);text.className="settings-result";
          text.style.maxHeight="240px";text.style.overflow="auto";text.style.whiteSpace="pre-wrap";box.append(text);
        }
      }else{
        const line=node("label");line.className="setting-row";
        const value=node("span",it("Current")+": "+currentValue+" · "+it("Proposed")+": "+(item.value==null?"—":it(String(item.value))));
        line.append(value,check);box.append(line);
      }
      if(item.reason)box.append(node("small",it(String(item.reason))));
    }
    applyButton=action("Apply selected",()=>{
      const reviewed=importPreview;const selection=[...importSelected];
      const details=items.filter(item=>selection.includes(item.id)).map(item=>it(item.title)+" → "+it(String(item.target))).join("\n");
      confirmAction(it("Confirm these exact local changes? Source files and security policy will not be modified.")+"\n"+details,()=>transact(async()=>{
        const result=await api("/desktop/settings-import/apply",{method:"POST",body:{...request(),revision:reviewed.revision,selected:selection,confirm:true}});
        const applied=Array.isArray(result.applied)?result.applied:[];
        const failed=Array.isArray(result.failed)?result.failed:[];
        const oldPrefs={...current.preferences};const oldDraft={...draft};
        accept(await api(endpoint));draft={...current.preferences};
        // Preserve unrelated unsaved UI drafts; imported preferences win only
        // for the keys explicitly confirmed in this action.
        for(const [key,value] of Object.entries(oldDraft))if(oldPrefs[key]!==value&&!applied.includes(key))draft[key]=value;
        if(refreshModels&&(applied.includes("model")||applied.includes("reasoning_effort")))await refreshModels(applied.includes("model"));
        if(applied.some(id=>id.startsWith("instruction_")||id==="reasoning_effort"||id==="context_window")){extensions=null;await refreshWorkspace();}
        const titles=applied.map(id=>it(items.find(item=>item.id===id)?.title||id));
        notice=(titles.length?it("Selected settings imported")+": "+titles.join(", "):it("Nothing was applied"))+
          (failed.length?"\n"+it("Failed")+": "+failed.map(row=>it(items.find(item=>item.id===row.id)?.title||row.id)+" — "+it(row.reason)).join("\n"):"");
        importPreview=null;importSelected=new Set();
      }));
    },importSelected.size===0);
    applyButton.textContent=it("Apply selected");controls(body,applyButton);
  }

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
    if (loading || loadError || (kind === "mcp" ? mcp : kind === "usage" ? usage : kind === "workspace" ? workspaceInfo : kind === "devices" ? devices : kind === "connections" ? connectionDetails : extensions)) return;
    loading = kind;
    const generation=epoch;
    // Render only after the current draw has finished, don't block the other pages.
    api(kind === "mcp" ? "/desktop/mcp" : kind === "usage" ? "/desktop/usage" : kind === "workspace" ? "/desktop/workspace" : kind === "devices" ? "/devices" : kind === "connections" ? "/desktop/connections" : "/desktop/extensions").then(data => {
      if (generation!==epoch) return;
      if (kind === "mcp") {
        adoptMcp(data);
      } else if (kind === "usage") usage = data; else if (kind === "workspace") workspaceInfo=data; else if (kind === "devices") devices=data.devices || []; else if (kind === "connections") connectionDetails=data; else extensions = data;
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
  function draftServer(s) { return {...s, url:s.url || "", bearer_ref:s.bearer_ref || "", argsText:JSON.stringify(s.args || []), transport:s.url ? "http" : "stdio"}; }
  function serverDoc(s) {
    let args;
    try { args = JSON.parse(s.argsText); } catch { throw Error(t("Arguments must be a JSON array of strings.")); }
    if (!Array.isArray(args) || args.some(a => typeof a !== "string")) throw Error(t("Arguments must be a JSON array of strings."));
    const base={id:s.id.trim(),command:s.transport==="http" ? "" : s.command.trim(),args:s.transport==="http" ? [] : args,enabled:!!s.enabled};
    if (s.transport==="http") {base.url=s.url.trim();if(s.bearer_ref.trim())base.bearer_ref=s.bearer_ref.trim();}
    return base;
  }
  function sameServer(a,b) { return a.id===b.id && a.command===b.command && (a.url||"")===(b.url||"") && (a.bearer_ref||"")===(b.bearer_ref||"") && JSON.stringify(a.args||[])===JSON.stringify(b.args||[]) && a.enabled===b.enabled; }
  function sameTarget(a,b) {return sameServer({...a,enabled:false},{...b,enabled:false});}
  function adoptMcp(data) { mcp=data; mcpHealth=data.health?.executed===false && data.health.revision===data.revision?data.health:null; mcpDraft=(data.servers||[]).map(draftServer); mcpResults.clear(); }
  const mcpResults=new Map();
  let mcpImportFormat="claude", mcpImportText="", mcpImportPreview=null, mcpTest=null;
  async function testMcp(exact) {
    if(saving)return;
    const requestId=Array.from(crypto.getRandomValues(new Uint8Array(16)),b=>b.toString(16).padStart(2,"0")).join("");
    const generation=epoch;
    saving=true;confirmation=null;notice="";mcpTest={id:requestId,server:exact.id};status.textContent=t("Testing connection…");draw();
    try {
      const result=await api("/desktop/mcp/test",{method:"POST",body:{id:exact.id,confirm:exact.id,revision:mcp.revision,request_id:requestId}});
      if(generation===epoch){mcpResults.set(exact.id,{result});notice=t("Connection verified.");}
    } catch(error) {
      if(generation===epoch){mcpResults.set(exact.id,{error:errorText(error)});notice=errorText(error);}
    } finally {mcpTest=null;saving=false;status.textContent="";if(dialog.open)draw();}
  }
  async function cancelMcpTest() {
    if(!mcpTest)return;
    const id=mcpTest.id;
    try {await api("/desktop/mcp/test/"+id+"/cancel",{method:"POST",body:{}});if(mcpTest?.id===id){notice=t("Cancellation requested.");draw();}}
    catch(error){if(mcpTest?.id===id){notice=errorText(error);draw();}}
  }
  function mcpPage() {
    if (!mcp) return ensureExtra("mcp");
    hint("MCP connections and all agent operations require explicit approval. Treat server output as untrusted. Never put secrets in arguments or URLs.");
    row("Sandbox availability", t(mcp.available ? "Available" : "Unavailable"));
    if (!mcp.available && mcp.reason) hint(mcp.reason);
    if(mcpHealth?.error)hint(mcpHealth.error);
    const readOnly=!!mcp.read_only||typeof mcp.revision!=="string"||!!mcpTest;
    if(readOnly)hint("Configuration is read-only in this environment.");
    const healthLabels={disabled:"Disabled",blocked:"Blocked",ready:"Ready for testing",unavailable:"Unavailable"};
    if(mcpTest){const button=action("Cancel connection test",cancelMcpTest);button.disabled=false;controls(body,button);}
    for (const entry of mcpDraft) {
      const saved=(mcp.servers||[]).find(s=>s.id===entry.id);
      let persisted=false;
      try { persisted=!!saved && sameServer(saved,serverDoc(entry)); } catch {}
      const box = card(entry.id || t("New server"), persisted ? t(saved.enabled ? "Enabled" : "Disabled") : t("Unsaved changes"));
      box.dataset.mcpId=entry.id;const state=mcpHealth?.servers?.find(v=>v.id===saved?.id);
      if(state&&persisted){const detail=node("small",t("Saved configuration")+": "+t(healthLabels[state.status]||"Unknown status")+(state.reason?" · "+state.reason:""));detail.className="mcp-health";box.append(detail);}
      const type=node("label",t("Transport")); type.className="settings-field";
      const select=node("select"); for (const [value,label] of [["stdio","Local stdio"],["http","Streamable HTTP"]]) {const o=node("option",t(label));o.value=value;select.append(o);}
      select.value=entry.transport; select.onchange=()=>{entry.transport=select.value;entry.enabled=false;draw();};type.append(select);
      box.append(input("text","Server ID",entry.id,v=>{entry.id=v;entry.enabled=false;}),type);
      if(entry.transport==="http") {
        box.append(input("text","Server endpoint (HTTPS or loopback HTTP)",entry.url,v=>{entry.url=v;entry.enabled=false;}));
        box.append(node("small",t(entry.bearer_ref?(entry.bearer_ref.startsWith("mcp-v3-")?"Credential configured in OS keyring":"Legacy credential reference: re-enter in native Settings"):"No authentication configured")));
        if(persisted && !readOnly && document.body.classList.contains("desktop") && !document.body.classList.contains("android-native") && /^[0-9a-f]{64}$/.test(mcp.revision||"")) {
          const link=node("a",t("Manage authentication in native Settings"));link.href="accordcode://mcp-auth/"+encodeURIComponent(saved.id)+"?revision="+mcp.revision;link.className="native-client-link";box.append(link);
        }else box.append(node("small",t("Save the exact server first. Authentication is managed in AccordCode Desktop.")));
      }
      else box.append(input("text","Executable (absolute path)",entry.command,v=>{entry.command=v;entry.enabled=false;}),input("textarea","Arguments (JSON array)",entry.argsText,v=>{entry.argsText=v;entry.enabled=false;}));
      if(readOnly||!!saved?.bearer_ref)box.querySelectorAll("input,textarea,select").forEach(control=>control.disabled=true);
      const test=action("Test saved server",()=>{
        let current;try{current=serverDoc(entry);}catch(error){notice=errorText(error);draw();return;}
        const exact=(mcp.servers||[]).find(s=>sameServer(s,current));
        if(!exact||!exact.enabled||!mcp.available){notice=t("Save this server before testing it.");draw();return;}
        confirmAction(t("Connect to this exact saved server and discover its capabilities?")+"\n"+exact.id+" · "+(exact.url||exact.command)+"\n"+(exact.bearer_ref?t("Credential configured in OS keyring")+"\n":"")+JSON.stringify(exact.args||[]),()=>testMcp(exact));
      },readOnly||!persisted||!saved?.enabled||!mcp.available);
      const toggle=action(saved?.enabled?"Disable server":"Enable server",()=>{
        let current;try{current=serverDoc(entry);}catch(error){notice=errorText(error);draw();return;}
        if(!saved||!sameServer(saved,current)){notice=t("Save this server before enabling it.");draw();return;}
        const enabling=!saved.enabled;
        confirmAction(t(enabling?"Enable this saved server for future separately approved agent operations?":"Disable this server for future agent operations?")+"\n"+saved.id+" · "+(saved.url||saved.command),()=>transact(async()=>{
          const servers=mcp.servers.map(s=>s.id===saved.id?{...s,enabled:enabling}:s);
          const data=await api("/desktop/mcp",{method:"PUT",body:{servers,revision:mcp.revision,confirmed_removals:[]}});
          mcp=data;mcpHealth=data.health?.executed===false&&data.health.revision===data.revision?data.health:null;entry.enabled=enabling;mcpResults.delete(saved.id);notice=t("MCP configuration saved.");
        }));
      },readOnly||!persisted||(!saved?.enabled&&!mcp.available));
      controls(box,test,toggle,action("Remove server",()=>{mcpDraft=mcpDraft.filter(s=>s!==entry);draw();},readOnly||!!saved?.bearer_ref));
      const inspection=mcpResults.get(entry.id);
      if(persisted&&inspection){
        const details=node("details"); details.open=true;details.append(node("summary",t("Connection details")));
        if(inspection.error) details.append(node("p",inspection.error));
        else {
          const r=inspection.result;
          details.append(node("p",t("Protocol")+": "+String(r.protocolVersion||"—")));
          for(const [key,label] of [["tools","Tools"],["resources","Resources"],["prompts","Prompts"]]){
            const items=Array.isArray(r[key])?r[key]:[];const list=node("details"); list.append(node("summary",t(label)+" · "+items.length));
            // textContent only: server names, descriptions and schemas are untrusted.
            const content=node("pre",JSON.stringify(items,null,2));content.style.whiteSpace="pre-wrap";content.style.overflowWrap="anywhere";list.append(content);details.append(list);
          }
          details.append(node("small",t("Sanitized diagnostic log")),node("p",(r.log||[]).map(v=>t(v)).join(" · ")));
        }
        box.append(details);
      }
    }
    controls(body,action("Refresh MCP configuration",()=>confirmAction(t("Discard unsaved MCP changes and refresh the saved configuration?"),()=>{confirmation=null;mcp=mcpDraft=mcpHealth=null;loadError=notice="";draw();})),action("Add server",()=>{mcpDraft.push(draftServer({id:"",command:"",args:[],enabled:false}));draw();},readOnly),action("Save MCP configuration",()=>{
      try {
        const servers=mcpDraft.map(serverDoc).map(s=>{
          const old=mcp.servers.find(v=>v.id===s.id);return {...s,enabled:!!old&&sameTarget(old,s)&&old.enabled};
        });
        const removed=(mcp.servers||[]).filter(old=>!servers.some(s=>s.id===old.id)).map(old=>old.id);
        const removal=removed.length?"\n"+t("Remove saved server configurations (executables are kept):")+"\n"+removed.join("\n"):"";
        confirmAction(t("Save server edits? New or modified servers are disabled until separately enabled.")+"\n"+servers.map(s=>s.id+" · "+(s.url||s.command)+" "+JSON.stringify(s.args||[])).join("\n")+removal,()=>transact(async()=>{
          adoptMcp(await api("/desktop/mcp",{method:"PUT",body:{servers,revision:mcp.revision,confirmed_removals:removed}}));notice=t("MCP configuration saved.");
        }));
      }catch(error){notice=errorText(error);draw();}
    },readOnly));
    const importer=card(t("Import MCP configuration"),t("Paste Claude Code JSON or Codex TOML. Preview only; no commands run. Credential fields and unsupported entries are skipped."));
    const select=node("select");for(const [v,label] of [["claude","Claude Code JSON"],["codex","Codex TOML"]]){const o=node("option",label);o.value=v;select.append(o);} select.value=mcpImportFormat;select.onchange=()=>{mcpImportFormat=select.value;mcpImportPreview=null;};
    importer.append(select,input("textarea","Configuration text",mcpImportText,v=>{mcpImportText=v;mcpImportPreview=null;}));if(readOnly)importer.querySelectorAll("select,textarea").forEach(control=>control.disabled=true);
    controls(importer,action("Preview import",()=>transact(async()=>{
      const text=mcpImportText;mcpImportText="";mcpImportPreview=null;
      mcpImportPreview=await api("/desktop/mcp/import-preview",{method:"POST",body:{format:mcpImportFormat,text}});
    }),readOnly));
    if(mcpImportPreview){
      const accepted=(mcpImportPreview.servers||[]).filter(s=>!mcpDraft.some(d=>d.id===s.id));
      importer.append(node("p",t("Import candidates")+": "+accepted.length),node("p",accepted.map(s=>s.id+" · "+(s.url||s.command)+" · "+t("Disabled")).join("\n")),node("p",t("Skipped (including duplicates)")+": "+((mcpImportPreview.skipped||[]).length+(mcpImportPreview.servers||[]).length-accepted.length)));
      controls(importer,action("Add disabled drafts",()=>{mcpDraft.push(...accepted.map(draftServer));mcpImportPreview=null;draw();},readOnly||!accepted.length),action("Discard preview",()=>{mcpImportPreview=null;draw();}));
    }
  }
  window.addEventListener("accordcode:mcp-changed",()=>{
    if(!mcp||!mcpDraft)return;
    let clean=false;try{clean=mcpDraft.length===mcp.servers.length&&mcpDraft.every(entry=>mcp.servers.some(saved=>sameServer(saved,serverDoc(entry))));}catch{}
    mcpResults.clear();if(clean){mcp=mcpHealth=null;loadError="";if(dialog.open)draw();}else{notice=t("Authentication changed. Refresh servers before saving other edits.");if(dialog.open)draw();}
  });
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
      for (const [v,l] of [["auto","Auto"],["low","Low"],["medium","Medium"],["high","High"],["xhigh","Extra high"],["max","Max"]]) select.add(new Option(t(l),v));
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
      const search = filterCards(library,"Search skills");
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
        for (const file of files.filter(file=>file.kind === "skill")) {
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
    } else if (page === "commands") {
      const library=node("section");
      library.className="skill-library";
      const query=filterCards(library,"Search commands");
      const custom=(extensions.commands || []).filter(command=>command.kind !== "built_in");
      const show=files=>{
        library.replaceChildren();
        const active=new Set((extensions.plugins||[]).filter(plugin=>plugin.enabled).map(plugin=>plugin.name));
        for (const file of files.filter(file=>file.kind==="command")) {
          const box=card(file.name,[file.plugin||file.origin,t("Custom")].filter(Boolean).join(" · "));
          if (active.has(file.plugin)) box.append(node("small",t("Disable to edit files.")));
          else controls(box,action("Edit",()=>editDocument(file),readOnly));
          library.append(box);
        }
        for(const command of custom) {
          if(files.some(file=>file.kind==="command"&&file.name===command.name))continue;
          library.append(card(command.name,command.description+" · "+t("Custom")));
        }
        query.oninput();
      };
      show([]);if(!readOnly)listDocuments(show);
      const builtins=node("details");
      builtins.className="builtin-command-reference";
      builtins.append(node("summary",t("Built-in terminal commands")));
      for(const command of (extensions.commands||[]).filter(command=>command.kind==="built_in")) {
        const line=node("div");line.append(node("code",command.name),node("span",command.description));builtins.append(line);
      }
      body.append(builtins);
      hint("Commands are listed for reference; terminal commands are not automatically executed by desktop chat.");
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

  let permissionInfo=null, permissionError="", permissionLoading=false, permissionEpoch=-1;
  function permissionRefresh() {
    permissionInfo=null;permissionError="";draw();
  }
  function ensurePermissions() {
    if(permissionEpoch!==epoch){
      permissionEpoch=epoch;permissionInfo=null;permissionError="";permissionLoading=false;
    }
    if(permissionInfo||permissionError||permissionLoading)return;
    const generation=epoch;permissionLoading=true;
    api("/desktop/permissions").then(data=>{
      if(generation===epoch)permissionInfo=data;
    }).catch(error=>{if(generation===epoch)permissionError=errorText(error);}).finally(()=>{
      if(generation!==epoch)return;
      permissionLoading=false;
      if(dialog.open&&page==="trust")draw();
    });
  }
  function permissionPage() {
    row("Folder",current.workspace);
    row("Local instructions",t((workspaceInfo?.trusted ?? current.trusted)?"Trusted":"Disabled"));
    row("Sandbox",workspaceInfo?.sandbox ?? current.sandbox);
    if(!workspaceInfo){
      if(loadError){hint(loadError);controls(body,action("Retry",()=>{loadError="";draw();}));}
      else{ensureExtra("workspace");hint("Loading…");}
      return;
    }
    const mode=$("mode-select");
    row("Selected task mode",mode?.selectedOptions?.[0]?.textContent || t("Unavailable"));
    row("Full access",t(workspaceInfo.full_access?"Enabled":"Disabled"));
    row("Tool network",t(workspaceInfo.no_network?"Disabled":"Available"));
    hint("These process limits were set at launch. They cannot be widened here. Network limits apply to tools, not model connections.");
    ensurePermissions();
    if(permissionError){hint(permissionError);controls(body,action("Refresh permissions",permissionRefresh));return;}
    if(!permissionInfo){hint("Loading…");return;}
    const info=permissionInfo;
    row("Active task modes",(info.active_modes||[]).join(", ")||t("None"));
    row("Owner shell environment",t(info.host_environment?"Enabled":"Disabled"));
    row("Desktop shell PATH",t(info.desktop_environment?"Enabled":"Disabled"));
    for(const dir of info.extra_dirs||[])row("Additional sandbox directory",dir);
    const locked=info.read_only||info.active_modes?.length>0;
    controls(body,action("Refresh permissions",permissionRefresh),
      action("Trust current folder",()=>confirmAction(t("Trust this folder and its descendants? Local instructions, hooks and approved executable tools may become active.")+"\n"+workspaceInfo.workspace,()=>transact(async()=>{
        workspaceInfo=await api("/desktop/workspace",{method:"POST",body:{trust:true}});
        current.trusted=workspaceInfo.trusted; mcp=mcpHealth=extensions=null;
        permissionInfo=null;await refreshWorkspace();notice=t("Folder trusted.");
      })),workspaceInfo.trusted||locked));
    heading("Tool approvals");
    hint("Plan mode is read-only. Write and Auto retain their runtime approval requirements. Deny rules take precedence; allow rules never override sandbox, trust, protected operations or one-time approval.");
    hint("Saved rules apply to this AccordCode user storage across workspaces, not just this folder. Changes require the local administrator and no active tasks.");
    if(locked)hint("Finish active tasks or open a writable local workspace before editing rules.");
    function change(list,kind,rule){
      const warning=kind==="remove"&&list==="deny"?t("Removing this deny rule may permit previously blocked calls; all other safeguards remain."):"";
      const operation=kind==="add"?t("Add rule"):t("Remove rule");
      const target=list==="allow"?t("Allowed rules"):t("Denied rules");
      const exact=JSON.stringify(rule);
      confirmAction(operation+" · "+target+"\n"+exact+"\n"+t("Scope: user storage; all workspaces.")+"\n"+warning,()=>transact(async()=>{
        try{permissionInfo=await api("/desktop/permissions",{method:"POST",body:{action:kind,list,rule,revision:info.revision,confirm:true}});}
        catch(error){permissionInfo=null;throw error;}
        notice=t("Permission rules saved.");
      }));
    }
    for(const list of ["allow","deny"]){
      const rules=info[list]||[];
      const box=card(t(list==="allow"?"Allowed rules":"Denied rules"),t(list==="allow"?"Standing approvals when the runtime permits them; protected actions still prompt.":"Explicit blocks; matching deny rules always win."));
      if(!rules.length)box.append(node("p",t("No saved rules")));
      for(const rule of new Set(rules)){
        const line=node("div");line.className="settings-actions";
        const value=node("code",JSON.stringify(rule)); value.style.overflowWrap="anywhere";value.style.whiteSpace="pre-wrap";value.style.flex="1";
        line.append(value,action("Remove rule",()=>change(list,"remove",rule),locked));box.append(line);
      }
      let rule="";
      const field=input("text",list==="allow"?"New allow rule":"New deny rule","",v=>{rule=v;add.disabled=locked||!v.trim();});
      const add=action("Add rule",()=>change(list,"add",rule),true);
      field.querySelector("input").placeholder=list==="allow"?"read_file:README.md":"bash:rm *";
      field.querySelector("input").disabled=locked;
      box.append(field);controls(box,add);
    }
    hint("Rule syntax: tool name or tool:pattern. * and ? match any text or one character. A deny-only * blocks all tools. New persistent approvals for shell, edits, network, browser, SSH and MCP are not offered.");
    if(info.project_deny?.length){
      const box=card(t("Trusted project denials"),t("Read-only here; loaded from local project settings."));
      for(const rule of info.project_deny)box.append(node("code",rule),node("br"));
    }
    if(info.blocked_tools?.length){
      const box=card(t("Blocked by launch policy"),t("These tools are unavailable under the current process constraints."));
      for(const entry of info.blocked_tools)box.append(node("p",entry.tool+" · "+entry.reason));
    }
    controls(body,action("MCP servers",()=>{page="mcp";draw();}),action("Marketplace",()=>{page="plugins";draw();}));
    if(notice)hint(notice);
  }

  function nativeNotificationSettings() {
    const caps=window.__accordcodeNativeNotifications;
    return document.body.classList.contains("desktop")&&!document.body.classList.contains("android-native")&&!document.body.classList.contains("android-app") &&
      typeof caps?.sound==="boolean" && typeof caps?.system_settings==="boolean" &&
      typeof draft?.agent_notifications==="boolean" && typeof draft?.notification_sound==="boolean" &&
      Number.isInteger(draft?.notification_volume) ? caps : null;
  }

  function notificationsPage() {
    const caps=nativeNotificationSettings(); if(!caps)return;
    const list=group("Agent notifications");
    function makeRow(key,title,description,control) {
      const row=node("label");row.className="setting-row";
      const info=node("span");info.className="setting-info";
      const titleNode=node("strong",t(title));titleNode.className="setting-title";titleNode.id="setting-title-"+key;
      const desc=node("small",t(description));desc.className="setting-description";desc.id="setting-description-"+key;
      info.append(titleNode,desc);
      const input=control.querySelector?.("input")||control;
      input.name=key;input.setAttribute("aria-labelledby",titleNode.id);input.setAttribute("aria-describedby",desc.id);
      row.append(info,control);list.append(row);
    }
    function toggle(key) {
      const input=node("input");input.type="checkbox";input.checked=draft[key];return input;
    }
    const master=toggle("agent_notifications"),sound=toggle("notification_sound");
    const volume=node("input");volume.type="range";volume.min="0";volume.max="100";volume.step="1";volume.value=String(draft.notification_volume);
    const volumeWrap=node("span");volumeWrap.className="notification-volume-control";
    const value=node("output",volume.value+"%");value.className="notification-volume-value";
    volumeWrap.append(volume,value);
    makeRow("agent_notifications","Agent notifications","Notify when a task finishes or needs your attention while AccordCode is not focused.",master);
    makeRow("notification_sound","Notification sound","Play a system notification sound when a desktop notification is delivered.",sound);
    makeRow("notification_volume","Sound volume","Change notification sound volume only, not system volume.",volumeWrap);
    const sync=()=>{
      sound.disabled=!master.checked||!caps.sound;
      volume.disabled=!master.checked||!sound.checked||!caps.sound;
    };
    master.onchange=()=>{draft.agent_notifications=master.checked;sync();};
    sound.onchange=()=>{draft.notification_sound=sound.checked;sync();};
    volume.oninput=()=>{draft.notification_volume=Number(volume.value);value.textContent=volume.value+"%";};
    sync();
    if(!caps.sound)hint("System sound playback is unavailable. Desktop notifications can still be enabled.");
    hint("Notifications never include your task text, code or credentials. Changes apply after saving.");
    if(caps.system_settings){
      const system=group("System");
      const line=node("div");line.className="setting-row";
      const info=node("span");info.className="setting-info";
      info.append(node("strong",t("System notification settings")));
      const link=node("a",t("Open settings"));link.href="accordcode://notifications/settings";link.className="settings-native-action";
      line.append(info,link);system.append(line);
    }else{
      hint("Your desktop's notification controls and permissions still apply.");
    }
  }

  function nativeBrowserSettings() {
    const value=window.__accordcodeNativeBrowserSettings;
    return document.body.classList.contains("desktop")&&!document.body.classList.contains("android-native")&&!document.body.classList.contains("android-app")&&
      ["system","embedded"].includes(value?.link_target)&&typeof value.open==="boolean"?value:null;
  }
  function browserAction(label,route,selected=null) {
    const link=node("a",t(label));link.className="browser-settings-action";link.href="accordcode://browser/"+route;
    if(selected!==null)link.setAttribute("aria-pressed",String(selected));
    return link;
  }
  function browserSettingsPage() {
    const info=nativeBrowserSettings();if(!info)return;
    const links=group("Default link destination");
    const choices=node("div");choices.className="browser-settings-choices";
    choices.append(browserAction("System browser","preferences/system",info.link_target==="system"),browserAction("Embedded browser","preferences/embedded",info.link_target==="embedded"));
    links.append(choices);
    hint("Applies immediately to public HTTPS links clicked in AccordCode. It does not change model network permissions or system browser settings.");
    heading("Browser session");
    row("Isolated browser",t(info.open?"Open":"Closed"));
    const session=node("section");session.className="browser-settings-choices";
    const open=browserAction(info.open?"Focus browser":"Open browser","open");open.onclick=()=>dialog.close();session.append(open);
    if(info.open)session.append(browserAction("Close browser","close"));
    session.append(browserAction("Clear browser session…","reset"));body.append(session);
    hint("Clear session asks for confirmation, discards this browser’s temporary data and sharing, and opens a fresh empty browser. Your system browser and conversations are unaffected.");
    heading("Fixed browser protections");
    row("Embedded browsing",t("Public HTTPS only"));
    row("Temporary browser data",t("Discarded when closed"));
    row("Downloads and file uploads",t("Disabled"));
    row("Assistant browsing",t("Page sharing and action approval required"));
    hint("The embedded browser blocks private network destinations and validates HTTPS certificates. It never gives the assistant browser passwords, cookies or form values. These protections cannot be disabled here.");
  }
  window.addEventListener("accordcode:browser-settings",()=>{
    // Native host updates only after its local operation succeeds.
    if(dialog.open&&page==="browser")draw();
  });

  function draw() {
    const query = search.value.trim().toLowerCase();
    pages.import=it("Import settings");
    const matches = Object.keys(pages).filter(key => {
      if(key==="import"&&(!document.body.classList.contains("desktop")||document.body.classList.contains("android-native")||document.body.classList.contains("android-app")))return false;
      if(key==="browser"&&!nativeBrowserSettings())return false;
      if(key==="notifications"&&!nativeNotificationSettings())return false;
      const labels = [pages[key], ...(fields[key] || []).map(field => field[1]), ...(fieldGroups[key] || []).map(g => g[0]), ...(extraSearch[key] || [])];
      return labels.some(label => t(label).toLowerCase().includes(query));
    });
    if (!matches.includes(page)) page = matches[0];
    save.hidden=page==="import"||page==="browser";
    nav.replaceChildren();
    body.replaceChildren();
    const groups=[
      ["Preferences",["work","appearance","voice","notifications","help"]],
      ["Agent",["agent","connections","usage","trust","browser"]],
      ["Extensions",["mcp","plugins","skills","commands","hooks","import"]],
      ["System",["devices"]],
      ["Project",["workspace"]]
    ];
    const grouped=document.body.classList.contains("desktop")&&!document.body.classList.contains("android-native");
    const addTab=key=>{
      const button = node("button", t(pages[key]));
      button.prepend(navigationIcon(key));
      button.dataset.page = key;
      button.setAttribute("aria-current", String(page === key));
      button.onclick = () => { page = key; loadError = ""; confirmation = null; notice = ""; draw(); nav.querySelector('[aria-current=true]').focus(); };
      nav.append(button);
    };
    if(grouped){
      const seen=new Set();
      for(const [label,keys] of groups){
        const visible=keys.filter(key=>matches.includes(key));
        if(!visible.length)continue;
        nav.append(Object.assign(node("span",t(label)),{className:"settings-nav-heading"}));
        for(const key of visible){addTab(key);seen.add(key);}
      }
      for(const key of matches)if(!seen.has(key))addTab(key);
    }else for(const key of matches)addTab(key);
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
          desc.className="setting-description";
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
      if(page==="trust"){const detail=box.querySelector("p");if(detail){detail.style.whiteSpace="pre-wrap";detail.style.overflowWrap="anywhere";}}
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
    if(page==="import"){importPage();body.scrollTop=0;return;}
    if(page==="browser"){browserSettingsPage();body.scrollTop=0;return;}
    if(page==="notifications"){notificationsPage();body.scrollTop=0;return;}
    if (page === "work") {
      hint("Changes to these preferences apply after saving.");
      if(document.body.classList.contains("desktop")&&!document.body.classList.contains("android-native")){
        heading("Application");
        const list=group();
        const actions=[["Check for updates","accordcode://check-updates","Check for a newer signed release."],["Quit AccordCode","accordcode://quit","Close AccordCode and its local workspace processes."]];
        for(const [label,uri,description] of actions){
          const line=node("div");line.className="setting-row";
          const info=node("span");info.className="setting-info";
          info.append(node("strong",t(label)),Object.assign(node("small",t(description)),{className:"setting-description"}));
          const actionLink=node("a",t(label));actionLink.href=uri;actionLink.className="settings-native-action";
          line.append(info,actionLink);list.append(line);
        }
        if(typeof current.version==="string"&&current.version) {heading("Version");row("Application version",current.version);}
      }
    }
    if (page === "workspace") {
      hint("Manage the current workspace and its local extensions. Each task belongs to one project folder.");
      if(loadError){hint(loadError);controls(body,action("Retry",()=>{loadError="";draw();}));}
      else if(!workspaceInfo){ensureExtra("workspace");hint("Loading…");}
      else {
        heading("Project folder");
        row("Folder",workspaceInfo.workspace||current.workspace||"—");
        if(workspaceInfo.git && !workspaceInfo.git.unavailable && workspaceInfo.git.repository!==false) row("Git branch",workspaceInfo.git.branch||"—");
        row("Local instructions",t(workspaceInfo.trusted?"Trusted":"Disabled"));
        if(document.body.classList.contains("desktop")&&!document.body.classList.contains("android-native")){
          const link=node("a",t("Open another project…"));link.href="accordcode://project";link.className="settings-native-action";link.onclick=()=>dialog.close();
          body.append(link);
        }
        heading("Workspace extensions");
        if(!extensions){ensureExtra("extensions");hint("Loading…");}
        else {
          const skills=extensions.skills||[],plugins=extensions.plugins||[],commands=(extensions.commands||[]).filter(c=>c.kind!=="built_in");
          row("Discovered skills",String(skills.length));
          row("Manually invoked skills",String(skills.filter(s=>s.manual_only).length));
          row("Enabled plugins",String(plugins.filter(p=>p.enabled).length)+" / "+plugins.length);
          row("Custom commands",String(commands.length));
          const go=key=>()=>{page=key;notice=loadError="";draw();};
          controls(body,action("Skills",go("skills")),action("Marketplace",go("plugins")),action("MCP servers",go("mcp")),action("Security & trust",go("trust")));
          hint("Counts are local discovery results, not estimated model tokens. Actual context usage is shown in Usage.");
        }
      }
      body.scrollTop=0;return;
    }
    if (page === "trust") {
      permissionPage();
    } else if (page === "connections") {
      const native = document.body.classList.contains("android-native");
      const desktop = document.body.classList.contains("desktop") && !native && !document.body.classList.contains("android-app");
      // Destination metadata is administrator-only. Do not copy it into /models,
      // which is also consumed by paired clients.
      const profiles = desktop && connectionDetails ? (connectionDetails.connections||[]).map(profile=>({...profile,default_model:profile.model_ids?.[0]})) : getConnections();
      if (desktop && !connectionDetails && !loadError) ensureExtra("connections");
      function link(label, route) {
        const a = node("a", t(label));
        a.href = "accordcode://" + route;
        a.onclick = () => dialog.close();
        return a;
      }
      const tools = node("section");
      tools.className = "connection-tools";
      // Lobe Icons 1.107.0 (MIT): exact, validated vector geometry vendored in
      // web/brand-assets; embedded here so the native client works offline.
      const brands={
  "openai": "<svg xmlns=\"http://www.w3.org/2000/svg\" fill=\"currentColor\" fill-rule=\"evenodd\" height=\"24\" viewBox=\"0 0 24 24\" width=\"24\" aria-hidden=\"true\" class=\"provider-brand-logo\"><path d=\"M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z\"/></svg>",
  "claude": "<svg xmlns=\"http://www.w3.org/2000/svg\" height=\"24\" viewBox=\"0 0 24 24\" width=\"24\" aria-hidden=\"true\" class=\"provider-brand-logo\"><path d=\"M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z\" fill=\"#D97757\" fill-rule=\"nonzero\"/></svg>",
  "gemini": "<svg xmlns=\"http://www.w3.org/2000/svg\" height=\"24\" viewBox=\"0 0 24 24\" width=\"24\" aria-hidden=\"true\" class=\"provider-brand-logo\"><path d=\"M20.616 10.835a14.147 14.147 0 01-4.45-3.001 14.111 14.111 0 01-3.678-6.452.503.503 0 00-.975 0 14.134 14.134 0 01-3.679 6.452 14.155 14.155 0 01-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 000 .975c.684.172 1.35.397 2.002.677a14.147 14.147 0 014.45 3.001 14.112 14.112 0 013.679 6.453.502.502 0 00.975 0c.172-.685.397-1.351.677-2.003a14.145 14.145 0 013.001-4.45 14.113 14.113 0 016.453-3.678.503.503 0 000-.975 13.245 13.245 0 01-2.003-.678z\" fill=\"#3186FF\"/><path d=\"M20.616 10.835a14.147 14.147 0 01-4.45-3.001 14.111 14.111 0 01-3.678-6.452.503.503 0 00-.975 0 14.134 14.134 0 01-3.679 6.452 14.155 14.155 0 01-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 000 .975c.684.172 1.35.397 2.002.677a14.147 14.147 0 014.45 3.001 14.112 14.112 0 013.679 6.453.502.502 0 00.975 0c.172-.685.397-1.351.677-2.003a14.145 14.145 0 013.001-4.45 14.113 14.113 0 016.453-3.678.503.503 0 000-.975 13.245 13.245 0 01-2.003-.678z\" fill=\"url(#lobe-icons-gemini-0-_R_0_)\"/><path d=\"M20.616 10.835a14.147 14.147 0 01-4.45-3.001 14.111 14.111 0 01-3.678-6.452.503.503 0 00-.975 0 14.134 14.134 0 01-3.679 6.452 14.155 14.155 0 01-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 000 .975c.684.172 1.35.397 2.002.677a14.147 14.147 0 014.45 3.001 14.112 14.112 0 013.679 6.453.502.502 0 00.975 0c.172-.685.397-1.351.677-2.003a14.145 14.145 0 013.001-4.45 14.113 14.113 0 016.453-3.678.503.503 0 000-.975 13.245 13.245 0 01-2.003-.678z\" fill=\"url(#lobe-icons-gemini-1-_R_0_)\"/><path d=\"M20.616 10.835a14.147 14.147 0 01-4.45-3.001 14.111 14.111 0 01-3.678-6.452.503.503 0 00-.975 0 14.134 14.134 0 01-3.679 6.452 14.155 14.155 0 01-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 000 .975c.684.172 1.35.397 2.002.677a14.147 14.147 0 014.45 3.001 14.112 14.112 0 013.679 6.453.502.502 0 00.975 0c.172-.685.397-1.351.677-2.003a14.145 14.145 0 013.001-4.45 14.113 14.113 0 016.453-3.678.503.503 0 000-.975 13.245 13.245 0 01-2.003-.678z\" fill=\"url(#lobe-icons-gemini-2-_R_0_)\"/><defs><linearGradient gradientUnits=\"userSpaceOnUse\" id=\"lobe-icons-gemini-0-_R_0_\" x1=\"7\" x2=\"11\" y1=\"15.5\" y2=\"12\"><stop stop-color=\"#08B962\"/><stop offset=\"1\" stop-color=\"#08B962\" stop-opacity=\"0\"/></linearGradient><linearGradient gradientUnits=\"userSpaceOnUse\" id=\"lobe-icons-gemini-1-_R_0_\" x1=\"8\" x2=\"11.5\" y1=\"5.5\" y2=\"11\"><stop stop-color=\"#F94543\"/><stop offset=\"1\" stop-color=\"#F94543\" stop-opacity=\"0\"/></linearGradient><linearGradient gradientUnits=\"userSpaceOnUse\" id=\"lobe-icons-gemini-2-_R_0_\" x1=\"3.5\" x2=\"17.5\" y1=\"13.5\" y2=\"12\"><stop stop-color=\"#FABC12\"/><stop offset=\".46\" stop-color=\"#FABC12\" stop-opacity=\"0\"/></linearGradient></defs></svg>",
  "openrouter": "<svg xmlns=\"http://www.w3.org/2000/svg\" fill=\"currentColor\" fill-rule=\"evenodd\" height=\"24\" viewBox=\"0 0 24 24\" width=\"24\" aria-hidden=\"true\" class=\"provider-brand-logo\"><path d=\"M18.654 3.87a5.087 5.087 0 110 10.174L23.7 19.09c.64.641.187 1.737-.72 1.737H8.48a8.479 8.479 0 010-16.958h10.175zM8.479 7.26a5.087 5.087 0 100 10.176 5.087 5.087 0 000-10.175z\"/></svg>",
  "anthropic": "<svg xmlns=\"http://www.w3.org/2000/svg\" fill=\"currentColor\" fill-rule=\"evenodd\" height=\"24\" viewBox=\"0 0 24 24\" width=\"24\" aria-hidden=\"true\" class=\"provider-brand-logo\"><path d=\"M13.827 3.52h3.603L24 20h-3.603l-6.57-16.48zm-7.258 0h3.767L16.906 20h-3.674l-1.343-3.461H5.017l-1.344 3.46H0L6.57 3.522zm4.132 9.959L8.453 7.687 6.205 13.48H10.7z\"/></svg>",
  "deepseek": "<svg xmlns=\"http://www.w3.org/2000/svg\" height=\"24\" viewBox=\"0 0 24 24\" width=\"24\" aria-hidden=\"true\" class=\"provider-brand-logo\"><path d=\"M23.748 4.482c-.254-.124-.364.113-.512.234-.051.039-.094.09-.137.136-.372.397-.806.657-1.373.626-.829-.046-1.537.214-2.163.848-.133-.782-.575-1.248-1.247-1.548-.352-.156-.708-.311-.955-.65-.172-.241-.219-.51-.305-.774-.055-.16-.11-.323-.293-.35-.2-.031-.278.136-.356.276-.313.572-.434 1.202-.422 1.84.027 1.436.633 2.58 1.838 3.393.137.093.172.187.129.323-.082.28-.18.552-.266.833-.055.179-.137.217-.329.14a5.526 5.526 0 01-1.736-1.18c-.857-.828-1.631-1.742-2.597-2.458a11.365 11.365 0 00-.689-.471c-.985-.957.13-1.743.388-1.836.27-.098.093-.432-.779-.428-.872.004-1.67.295-2.687.684a3.055 3.055 0 01-.465.137 9.597 9.597 0 00-2.883-.102c-1.885.21-3.39 1.102-4.497 2.623C.082 8.606-.231 10.684.152 12.85c.403 2.284 1.569 4.175 3.36 5.653 1.858 1.533 3.997 2.284 6.438 2.14 1.482-.085 3.133-.284 4.994-1.86.47.234.962.327 1.78.397.63.059 1.236-.03 1.705-.128.735-.156.684-.837.419-.961-2.155-1.004-1.682-.595-2.113-.926 1.096-1.296 2.746-2.642 3.392-7.003.05-.347.007-.565 0-.845-.004-.17.035-.237.23-.256a4.173 4.173 0 001.545-.475c1.396-.763 1.96-2.015 2.093-3.517.02-.23-.004-.467-.247-.588zM11.581 18c-2.089-1.642-3.102-2.183-3.52-2.16-.392.024-.321.471-.235.763.09.288.207.486.371.739.114.167.192.416-.113.603-.673.416-1.842-.14-1.897-.167-1.361-.802-2.5-1.86-3.301-3.307-.774-1.393-1.224-2.887-1.298-4.482-.02-.386.093-.522.477-.592a4.696 4.696 0 011.529-.039c2.132.312 3.946 1.265 5.468 2.774.868.86 1.525 1.887 2.202 2.891.72 1.066 1.494 2.082 2.48 2.914.348.292.625.514.891.677-.802.09-2.14.11-3.054-.614zm1-6.44a.306.306 0 01.415-.287.302.302 0 01.2.288.306.306 0 01-.31.307.303.303 0 01-.304-.308zm3.11 1.596c-.2.081-.399.151-.59.16a1.245 1.245 0 01-.798-.254c-.274-.23-.47-.358-.552-.758a1.73 1.73 0 01.016-.588c.07-.327-.008-.537-.239-.727-.187-.156-.426-.199-.688-.199a.559.559 0 01-.254-.078c-.11-.054-.2-.19-.114-.358.028-.054.16-.186.192-.21.356-.202.767-.136 1.146.016.352.144.618.408 1.001.782.391.451.462.576.685.914.176.265.336.537.445.848.067.195-.019.354-.25.452z\" fill=\"#4D6BFE\"/></svg>"
};
      function providerIcon(label,route,icon,apiKey=false) {
        const a=link(label,route);
        a.textContent="";
        a.setAttribute("aria-label",t(label));a.title=t(label);
        a.className="provider-icon";
        a.innerHTML=icon; // trusted fixed, validated SVG; never user/provider data
        if(apiKey) {
          a.classList.add("provider-api");
          const badge=document.createElement("span");
          badge.className="provider-api-badge";badge.setAttribute("aria-hidden","true");
          badge.innerHTML='<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="5" cy="5" r="3"/><path d="m7 7 6 6m-2-2 2-2"/></svg>';
          a.append(badge);
        }
        return a;
      }
      if (desktop) {
        tools.classList.add("provider-icons");
        tools.append(
          providerIcon("Continue with ChatGPT","connections/chatgpt",brands.openai),
          providerIcon("Claude Code · native account","clients/claude",brands.claude),
          providerIcon("Google Gemini · API key","connections/new/gemini",brands.gemini,true),
          providerIcon("Sign in with OpenRouter","connections/oauth",brands.openrouter),
          providerIcon("Claude API · API key","connections/new/anthropic",brands.anthropic,true),
          providerIcon("OpenAI API · API key","connections/new/openai",brands.openai,true),
          providerIcon("DeepSeek · API key","connections/new/deepseek",brands.deepseek,true),
          providerIcon("Provider accounts (native clients)","clients",'<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="5" width="18" height="14" rx="3" fill="none"/><path d="m6 9 3 3-3 3m6 0h5" fill="none" stroke-width="2"/></svg>'),
          providerIcon("Add API connection","connections/new",'<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 5v14M5 12h14" fill="none" stroke-width="2"/></svg>')
        );
      }
      else if (native) tools.append(link("Manage connections…", "connections"));
      else hint("Manage API connections in the terminal with /connections.");
      body.append(tools);
      if (notice) hint(notice);
      if (desktop && loadError) { hint(loadError); controls(body,action("Retry",()=>{loadError="";connectionDetails=null;draw();})); }
      if (desktop && !connectionDetails && !loadError) hint("Loading…");
      if (desktop && connectionDetails?.cleanup_pending) hint("Some removed keys still await secure-store cleanup. Use Connections retry-cleanup after unlocking the keyring.");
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
          if(desktop) connectionDetails=await api("/desktop/connections");
        })));
        if (chatgpt && desktop && /^[a-f0-9]{32}$/.test(profile.id)) {
          buttons.push(link(profile.signed_in === false ? "Continue with ChatGPT" : "Sign in again", "connections/chatgpt/reauth/" + profile.id));
          if (profile.signed_in !== false) buttons.push(link("Sign out", "connections/chatgpt/signout/" + profile.id));
          buttons.push(link("Manage usage", "connections/chatgpt/usage"));
        }
        if (desktop && chatgpt && profile.signed_in === false) box.append(node("small",t("ChatGPT identities are retained after sign-out; use the supported sign-in flow to reconnect.")));
        if (desktop && connectionDetails && profile.editable===true && profile.auth_kind==="api_key" && typeof profile.base_url==="string") {
          const trash=action("Delete connection",()=>confirmAction(
            t("Delete this saved API connection and its local key? Your conversation history is kept. The provider key is not revoked remotely; no alternative account is selected automatically.")+"\n\n"+profile.name+"\n"+profile.base_url,
            ()=>transact(async()=>{
              let deleted;
              try {
                deleted=await api(path,{method:"DELETE",body:{confirm:true,id:profile.id,name:profile.name,base_url:profile.base_url}});
              } catch(error) {
                try { connectionDetails=await api("/desktop/connections"); await refreshModels(); } catch (_) {}
                throw error;
              }
              if(deleted.deleted!==true||deleted.id!==profile.id) throw new Error(t("Unexpected deletion response. Refresh Connections."));
              connectionDetails={...connectionDetails,connections:connectionDetails.connections.filter(p=>p.id!==profile.id).map(p=>({...p,active:p.id===deleted.active_connection})),active_connection:deleted.active_connection,cleanup_pending:deleted.cleanup_pending};
              const message=t(deleted.cleanup_pending?"Connection removed; secure-store cleanup is pending.":"Connection deleted. Conversation history was kept.");
              notice=message;
              try { await refreshModels(); connectionDetails=await api("/desktop/connections"); }
              catch(error) { notice=message+" "+t("Refresh failed. Reopen Connections to verify."); }
            })
          ));
          trash.className="connection-delete";
          trash.title=trash.getAttribute("aria-label")||t("Delete connection")+": "+profile.name;
          trash.setAttribute("aria-label",trash.title);
          const icon=document.createElementNS("http://www.w3.org/2000/svg","svg");
          icon.setAttribute("viewBox","0 0 20 20");icon.setAttribute("aria-hidden","true");
          const glyph=document.createElementNS(icon.namespaceURI,"path");
          glyph.setAttribute("d","M3 5h14M8 5V3h4v2m3 0-1 12H6L5 5m3 3v6m4-6v6");
          icon.append(glyph);trash.replaceChildren(icon);buttons.push(trash);
        }
        controls(box, ...buttons);
        box.append(result);
      }
    } else if (page === "help") {
      const shortcutGroup = (title, items) => {
        const list = group(title);
        list.dataset.readonly = "true";
        for (const [label, binding, note] of items) {
          const line = node("div");
          line.className = "setting-row";
          const info = node("span");
          info.className = "setting-info";
          const name = node("strong", t(label));
          name.className = "setting-title";
          info.append(name);
          if (note) info.append(node("small", t(note)));
          const keys = node("kbd", binding);
          keys.style.whiteSpace = "nowrap";
          line.append(info, keys);
          list.append(line);
        }
      };
      shortcutGroup("Task navigation", [
        ["New task", "Ctrl + N"],
        ["Search tasks", "Ctrl + K"],
        ["Open first result", "Enter", "In task search"],
        ["Previous task", "Ctrl + Alt + J", "Outside text fields"],
        ["Next task", "Ctrl + Alt + K", "Outside text fields"],
        ["Pin or unpin task", "Ctrl + Alt + P", "Outside text fields"],
        ["Archive or restore task", "Ctrl + Alt + A", "Outside text fields"]
      ]);
      shortcutGroup("Workspace", [
        ["Settings", "Ctrl + ,"],
        ["Toggle sidebar", "Ctrl + Alt + S"],
        ["Toggle task details", "Ctrl + Alt + I"],
        ["Select model", "Ctrl + M"],
        ["Focus composer", "Ctrl + Alt + C"]
      ]);
      shortcutGroup("Conversation", [
        ["Send", "Ctrl + Enter"],
        ["New line", "Shift + Enter"],
        ["Stop", "Esc", "While generating"],
        ["Previous prompt", "Alt + ↑"],
        ["Next prompt", "Alt + ↓"]
      ]);
      if (document.body.classList.contains("desktop") &&
          !document.body.classList.contains("android-native") &&
          !document.body.classList.contains("android-app")) {
        shortcutGroup("Native desktop window", [
          ["New window", "Ctrl + Shift + N"],
          ["Open project", "Ctrl + O"],
          ["Toggle browser", "Ctrl + B"],
          ["Focus browser address", "Ctrl + L", "When browser is open"],
          ["Close window", "Ctrl + W", "Closes focused browser first"],
          ["Quit AccordCode", "Ctrl + Q"],
          ["Zoom in", "Ctrl + +"],
          ["Zoom out", "Ctrl + −"],
          ["Reset zoom", "Ctrl + 0"]
        ]);
      }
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
    importReset();importSource="codex";importScope="user";importInstructions=false;
    pluginName=pluginSource=marketQuery="";
    marketSource="local"; manualOpen=false; catalogs.clear();
    mcpImportText="";mcpImportPreview=null;mcpResults.clear();
    workspaceInfo = usage = extensions = mcp = mcpDraft = mcpHealth = devices = pairing = connectionDetails = null; loadError = notice = ""; confirmation = null;
    search.value = "";
    status.textContent = current.preferences_recovered ? t("Recovered compatible settings. The original is backed up when you save.") : "";
    draw();
    dialog.showModal();
    search.focus();
  }
  function accept(data) {
    current = data;
    $("profile").hidden = false;
    if ($("plugins-open")) $("plugins-open").hidden = false;
    document.querySelectorAll("#account-menu [data-page=plugins], #account-menu [data-page=usage], #usage-open").forEach(button=>button.hidden=false);
    const desktop=document.body.classList.contains("desktop")&&!document.body.classList.contains("android-native");
    apply(data.preferences);
    if(desktop){
      const profile=$("profile");
      profile.removeAttribute("popovertarget");profile.removeAttribute("aria-haspopup");
      profile.removeAttribute("aria-expanded");
      profile.classList.add("direct-settings");
      profile.title=t("Settings");profile.setAttribute("aria-label",t("Settings"));
      profile.onclick=()=>open("work");
      $("username").textContent=t("Settings");
      $("initial").hidden=true;
      profile.querySelector(".caret").hidden=true;
      $("sidebar-settings-icon").removeAttribute("hidden");
      $("account-label").textContent="";
    }else{
      $("username").textContent=$("account-label").textContent=data.username;
      $("initial").textContent=[...data.username][0]?.toUpperCase()||"A";
    }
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
