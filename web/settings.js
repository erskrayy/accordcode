// Preferences are edited as a draft. Only apply the server's confirmed values.
function createSettings(api, apply, getConnections) {
  const $ = id => document.getElementById(id);
  const dialog = $("settings");
  const search = $("settings-search");
  const nav = $("settings-nav");
  const body = $("settings-body");
  const save = $("settings-save");
  const status = $("save-status");
  const t = window.uiText;
  const endpoint = "/desktop/preferences";
  const pages = {work: "Work", appearance: "Appearance", connections: "Connections", help: "Help"};
  const fields = {
    work: [
      ["default_mode", "Default mode", {write: "Confirm edits", plan: "Plan · read only"}],
      ["send_enter", "Send with Enter"],
      ["show_environment", "Show environment in wide windows"],
    ],
    appearance: [
      ["language", "Language", {en: "English", ru: "Русский"}],
      ["theme", "Theme", {dark: "Dark", dim: "Dim", light: "Light"}],
      ["font_size", "Font size", Object.fromEntries([13,14,15,16,17,18,19].map(n => [n, `${n} px`]))],
      ["transcript", "Transcript", {normal: "Normal", focus: "Compact", verbose: "Expanded"}],
    ],
  };
  let current, draft, page, saving = false;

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
      const labels = [pages[key], ...(fields[key] || []).map(field => field[1])];
      return labels.some(label => t(label).toLowerCase().includes(query));
    });
    if (!matches.includes(page)) page = matches[0];
    nav.replaceChildren();
    body.replaceChildren();
    for (const key of matches) {
      const button = node("button", t(pages[key]));
      button.dataset.page = key;
      button.setAttribute("aria-current", String(page === key));
      button.onclick = () => { page = key; draw(); nav.querySelector('[aria-current=true]').focus(); };
      nav.append(button);
    }
    if (!page) return body.append(node("p", t("No matches")));
    body.append(node("h2", t(pages[page])));
    for (const [key, title, choices] of fields[page] || []) {
      const label = node("label", t(title));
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
        draft[key] = !choices ? input.checked : key === "font_size" ? Number(input.value) : input.value;
      };
      label.append(input);
      body.append(label);
    }
    if (page === "work") {
      row("Folder", current.workspace);
      row("Local instructions", t(current.trusted ? "Trusted" : "Disabled"));
      row("Sandbox", current.sandbox);
    } else if (page === "connections") {
      const profiles = getConnections();
      if (!profiles.length) body.append(node("p", t("No connection")));
      for (const profile of profiles) {
        const line = node("div", profile.name);
        line.append(node("span", profile.default_model || profile.protocol));
        body.append(line);
      }
      if (document.body.classList.contains("desktop")) {
        const manage = node("a", t("Manage connections…"));
        manage.href = "accordcode://settings";
        manage.onclick = () => dialog.close();
        body.append(manage);
      } else body.append(node("p", t("Manage API connections in the terminal with /connections.")));
    } else if (page === "help") {
      row("New task", "Ctrl + N");
      row("Search tasks", "Ctrl + K");
      row("Settings", "Ctrl + ,");
      row("Send", "Ctrl + Enter");
      row("New line", "Shift + Enter");
      row("Stop", "Esc");
      body.append(node("p", t("Start Council in a new task. Continue a previous review from its saved history.")));
    }
    body.scrollTop = 0;
  }

  function open(key) {
    if (!current || dialog.open) return;
    $("account-menu").hidePopover?.();
    draft = {...current.preferences};
    page = key;
    status.textContent = search.value = "";
    draw();
    dialog.showModal();
    search.focus();
  }
  function accept(data) {
    current = data;
    $("profile").hidden = false;
    $("username").textContent = $("account-label").textContent = data.username;
    $("initial").textContent = [...data.username][0]?.toUpperCase() || "A";
    apply(data.preferences);
  }
  document.querySelectorAll("#account-menu [data-page]").forEach(button => {
    button.onclick = () => open(button.dataset.page);
  });
  search.oninput = draw;
  $("settings-close").onclick = $("settings-cancel").onclick = () => dialog.close();
  dialog.oncancel = event => { if (saving) event.preventDefault(); };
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
    $("profile").hidden = true;
    accept(await api(endpoint));
  };
}
