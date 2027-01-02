/* AccordCode Git review: authenticated same-origin API, text-only rendering.
   The browser never supplies a repository path, shell command, or credentials. */
(function (global) {
  "use strict";
  let installState = null;
  let ui = null;
  let snapshot = null;
  let workingSummary = null;
  let reviewView = "working";
  let summary = null;
  let selected = null;
  let scope = "";
  let offset = 0;
  let backOffsets = [];
  let fileLimit = 200;
  let statusEpoch = 0;
  let diffEpoch = 0;
  let statusAbort = null;
  let diffAbort = null;

  const ru = {
    "Git changes":"Изменения Git", "Read only":"Только чтение",
    "Review changes":"Просмотреть изменения", "Refresh":"Обновить",
    "Close":"Закрыть", "Clean working tree":"Нет изменений",
    "Changed files":"Изменённые файлы", "Search files":"Поиск файлов",
    "Local comparison":"Локальное сравнение", "Working changes":"Рабочие изменения",
    "Local ref; no fetch":"Локальная ссылка; без fetch", "Compare origin/main":"Сравнить с origin/main",
    "Staged":"В индексе", "Working tree":"Рабочая копия",
    "Untracked":"Новые", "No matches":"Не найдено",
    "Choose a changed file":"Выбери изменённый файл",
    "Loading Git status…":"Получаем статус Git…", "Loading diff…":"Загрузка diff…",
    "Git is unavailable":"Git недоступен", "No diff in this scope":"Нет diff в этом разделе",
    "Previous":"Назад","Next":"Далее","Lines":"Строки","of":"из",
    "Show more files":"Показать ещё файлы",
    "Counts unavailable for some files":"Для части файлов нет точных счётчиков",
    "Some paths are omitted or unsupported":"Часть путей недоступна или не поддерживается",
    "Diff is restricted for this path":"Diff этого пути недоступен",
    "Diff preview reached the safe size limit":"Diff достиг безопасного лимита размера",
    "Some lines are shortened":"Длинные строки сокращены",
    "Binary file":"Бинарный файл", "Not a Git repository":"Папка не является репозиторием Git",
    "Copy branch":"Скопировать ветку","Copied":"Скопировано",
    "Staged and working changes; binary files do not count as lines.":"Изменения индекса и рабочей копии; бинарные файлы не считаются строками."
  };
  const t = (text) => {
    const local = global.uiText?.(text);
    if (local && local !== text) return local;
    return document.documentElement.lang === "ru" ? ru[text] || text : text;
  };
  const num = n => Number.isSafeInteger(n) && n >= 0;
  function safeLabel(value) {
    return String(value ?? "").replace(/[\x00-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/g, c => "\\u{" + c.codePointAt(0).toString(16) + "}");
  }
  function scopes(file) {
    if(file?.base)return ["base"];
    if (!file || file.untracked) return file?.untracked ? ["untracked"] : [];
    const result = [];
    if (typeof file.index === "string" && file.index !== " ") result.push("staged");
    if (typeof file.worktree === "string" && file.worktree !== " ") result.push("working");
    return result;
  }
  function counts(value) {
    return num(value?.additions) && num(value?.deletions)
      ? {add: "+" + value.additions, del:"−" + value.deletions}
      : {add:"", del:""};
  }
  function el(tag, className, text) {
    const element = document.createElement(tag);
    if (className) element.className = className;
    if (text !== undefined) element.textContent = String(text);
    return element;
  }
  function button(text, className, action) {
    const node = el("button", className, text);
    node.type = "button";
    node.addEventListener("click", action);
    return node;
  }
  function countBadge(value) {
    const node = el("span","git-counts");
    const c = counts(value);
    if (c.add) node.append(el("span","git-added",c.add),el("span","git-deleted",c.del));
    else node.append(el("span","git-muted","—"));
    return node;
  }
  function available(info) {
    return !!info && info.repository !== false && !info.unavailable && typeof info.branch === "string";
  }
  function stopRequests() {
    statusEpoch++; diffEpoch++;
    statusAbort?.abort(); diffAbort?.abort();
  }
  function update(info) {
    if (!installState) return;
    summary = info;
    if(info?.view!=="base")workingSummary=info;
    const {branch, panel, details} = installState;
    branch.hidden = !info;
    panel.replaceChildren();
    if (details) {details.hidden = !info; details.replaceChildren();}
    if (!info) return;
    const label = safeLabel(info.branch || "Git");
    branch.replaceChildren(el("span","git-branch-name",label));
    if (available(info)) branch.append(countBadge(info));
    branch.title = label + (available(info) ? " · " + t("Git changes") : "");
    branch.setAttribute("aria-label",t("Git changes") + ": " + label);
    const heading=el("div","git-popup-heading");
    heading.append(el("strong","",label),el("span","git-readonly",t("Read only")));
    panel.append(heading);
    if (!available(info)) {
      panel.append(el("p","git-message",safeLabel(info.error || t("Git is unavailable"))));
    } else {
      const row=el("div","git-popup-summary");
      row.append(el("span","",info.dirty ? (num(info.file_count)?info.file_count+" "+t("Changed files").toLowerCase():t("Git changes")):t("Clean working tree")),countBadge(info));
      panel.append(row);
      if (details) {
        details.append(el("span","",label),document.createTextNode(" · "),countBadge(info));
      }
      panel.append(button(t("Review changes"),"git-review-trigger",openReview));
    }
    const actions=el("div","git-popup-actions");
    if (available(info)) actions.append(button(t("Copy branch"),"",async event=>{
      try { await navigator.clipboard.writeText(info.branch); event.currentTarget.textContent=t("Copied"); }
      catch (_) {
        const input=el("textarea");input.value=info.branch; input.style.cssText="position:fixed;left:-9999px;top:0";
        panel.append(input); input.select(); try { if(document.execCommand?.("copy")) event.currentTarget.textContent=t("Copied"); } finally { input.remove(); }
      }
    }));
    actions.append(button(t("Refresh"),"",async ()=>{
      try {
        const result=await installState.api("/desktop/git/status");
        update(result?.repository===false?null:result);
      } catch(error) {
        panel.append(el("p","git-message",safeLabel(error.message || t("Git is unavailable"))));
      }
    }));
    panel.append(actions);
  }
  function buildReview(){
    if(ui)return ui;
    const dialog=el("dialog","git-review-dialog");dialog.setAttribute("aria-label",t("Git changes"));
    const header=el("header","git-review-header");
    const title=el("div","git-review-title");
    const label=el("strong","",t("Git changes"));const branch=el("span","git-muted");
    title.append(label,branch);
    const headStats=el("div","git-review-stats");
    const views=el("div","git-review-views");
    const workingView=button(t("Working changes"),"git-view-tab",()=>{reviewView="working";selected=null;loadStatus();});
    const baseView=button(t("Compare origin/main"),"git-view-tab",()=>{reviewView="base";selected=null;loadStatus();});
    baseView.title=t("Local ref; no fetch");baseView.hidden=true;
    views.append(workingView,baseView);
    const refresh=button(t("Refresh"),"git-flat",loadStatus);
    const close=button("×","git-close",()=>dialog.close());
    close.title=t("Close");close.setAttribute("aria-label",t("Close"));
    header.append(title,headStats,refresh,close);
    const body=el("div","git-review-workspace");
    const left=el("aside","git-files-pane");
    const fileHeader=el("div","git-files-title");const fileCount=el("span","git-muted");
    fileHeader.append(el("strong","",t("Changed files")),fileCount);
    const search=el("input","git-file-search");
    search.type="search";search.placeholder=t("Search files");search.setAttribute("aria-label",t("Search files"));
    search.addEventListener("input",()=>{fileLimit=200;renderFiles();});
    const files=el("div","git-file-list");
    left.append(fileHeader,search,files);
    const right=el("section","git-diff-pane");
    const pathbar=el("div","git-file-heading");
    const filePath=el("strong","git-file-path",t("Choose a changed file"));
    const tabs=el("div","git-scope-tabs");
    pathbar.append(filePath,tabs);
    const message=el("p","git-message");message.setAttribute("role","status");message.hidden=true;
    const diff=el("div","git-diff-body");diff.tabIndex=0;
    const pagination=el("footer","git-pagination");pagination.hidden=true;
    const pageText=el("span","git-muted");
    const prev=button(t("Previous"),"git-flat",()=>{if(backOffsets.length){offset=backOffsets.pop();loadDiff();}});
    const next=button(t("Next"),"git-flat",()=>{if(num(ui.nextOffset)){backOffsets.push(offset);offset=ui.nextOffset;loadDiff();}});
    pagination.append(pageText,prev,next);
    right.append(pathbar,message,diff,pagination);
    body.append(left,right);dialog.append(header,views,body);
    dialog.addEventListener("close",()=>{stopRequests();selected=null;snapshot=null;summary&&installState?.branch.focus();});
    dialog.addEventListener("cancel",()=>stopRequests());
    dialog.addEventListener("keydown",event=>{
      if(event.key==="Escape"){event.preventDefault();event.stopPropagation();dialog.close();}
    },true);
    document.body.append(dialog);
    ui={dialog,branch,headStats,views,workingView,baseView,refresh,fileCount,search,files,filePath,tabs,message,diff,pagination,pageText,prev,next,nextOffset:null};
    return ui;
  }
  function openReview(){
    try { installState.hidePopup?.(installState.panel); } catch(_){}
    try { installState.panel.hidePopover?.(); } catch(_){}
    const view=buildReview();
    if(!view.dialog.open) view.dialog.showModal();
    selected=null;scope="";offset=0;backOffsets=[];fileLimit=200;reviewView="working";
    view.search.value="";
    loadStatus();
  }
  function setMessage(text){
    if(!ui) return;
    ui.message.hidden=!text;
    ui.message.textContent=text || "";
  }
  async function loadStatus(){
    if(!ui || !ui.dialog.open)return;
    const mine=++statusEpoch;
    statusAbort?.abort();statusAbort=new AbortController();
    diffAbort?.abort();diffEpoch++;
    ui.refresh.disabled=true;setMessage(t("Loading Git status…"));
    try {
      const result=await installState.api(reviewView==="base"?"/desktop/git/compare":"/desktop/git/status",{signal:statusAbort.signal});
      if(mine!==statusEpoch||!ui.dialog.open)return;
      snapshot=result;
      if(reviewView==="working") update(result?.repository===false?null:result);
      ui.branch.textContent=safeLabel(result.branch || "")+(reviewView==="base"?" → origin/main":"");
      ui.workingView.setAttribute("aria-pressed",String(reviewView==="working"));
      ui.baseView.setAttribute("aria-pressed",String(reviewView==="base"));
      ui.baseView.hidden=!result.compare_base&&!workingSummary?.compare_base;
      ui.headStats.replaceChildren(countBadge(result),el("span","git-readonly",t("Read only")));
      ui.headStats.title=t(reviewView==="base"?"Local ref; no fetch":"Staged and working changes; binary files do not count as lines.");
      ui.fileCount.textContent=num(result.file_count)?String(result.file_count):"";
      const all=Array.isArray(result.files)?result.files:[];
      const retained=all.find(f=>f.path===selected?.path);
      selected=retained || all[0] || null;
      if(selected) {
        const options=scopes(selected);
        scope=options.includes(scope)?scope:options[0]||"";
        offset=0;backOffsets=[];
      }
      renderFiles();
      renderSelection();
      if(selected)loadDiff();
      else setMessage(result.repository===false?t("Not a Git repository"):t("Clean working tree"));
    } catch (error){
      if(mine!==statusEpoch||error.name==="AbortError")return;
      snapshot=null;selected=null;ui.files.replaceChildren();ui.diff.replaceChildren();ui.tabs.replaceChildren();
      ui.pagination.hidden=true;
      setMessage(safeLabel(error.message||t("Git is unavailable")));
    } finally {if(mine===statusEpoch)ui.refresh.disabled=false;}
  }
  function fileCode(file){
    if(file.untracked)return "?";
    const code=(file.index||"").trim()+(file.worktree||"").trim();
    return code || "·";
  }
  function renderFiles(){
    if(!ui)return;
    ui.files.replaceChildren();
    const all=Array.isArray(snapshot?.files)?snapshot.files:[];
    const query=ui.search.value.trim().toLowerCase();
    const filtered=all.filter(f=>String(f.path).toLowerCase().includes(query)||String(f.old_path||"").toLowerCase().includes(query));
    for(const f of filtered.slice(0,fileLimit)){
      const row=button("","git-file-row",()=>{
        selected=f;scope=scopes(f).includes(scope)?scope:scopes(f)[0]||"";
        offset=0;backOffsets=[];renderFiles();renderSelection();loadDiff();
      });
      const code=el("span","git-file-code",fileCode(f));code.dataset.code=fileCode(f)[0];
      const text=el("span","git-file-label");
      const path=String(f.path);const slash=path.lastIndexOf("/");
      text.append(el("strong","git-file-name",safeLabel(path.slice(slash+1))));
      if(slash>=0)text.append(el("small","git-file-dir",safeLabel(path.slice(0,slash))));
      if(f.old_path)text.append(el("small","git-file-dir","← "+safeLabel(f.old_path)));
      row.title=safeLabel(path)+(f.diff_available===false?" · "+t("Diff is restricted for this path"):"");
      row.setAttribute("aria-pressed",String(f.path===selected?.path));
      row.append(code,text,countBadge(f));ui.files.append(row);
    }
    if(!filtered.length)ui.files.append(el("p","git-list-note",query?t("No matches"):t("Clean working tree")));
    if(filtered.length>fileLimit)ui.files.append(button(t("Show more files"),"git-flat git-more",()=>{fileLimit+=200;renderFiles();}));
    if(snapshot?.files_truncated)ui.files.append(el("p","git-list-note",t("Some paths are omitted or unsupported")));
    if(snapshot?.counts_complete===false)ui.files.append(el("p","git-list-note",t("Counts unavailable for some files")));
  }
  function renderSelection(){
    ui.filePath.textContent=selected?safeLabel(selected.path):t("Choose a changed file");
    ui.filePath.title=ui.filePath.textContent;
    ui.tabs.replaceChildren();
    for(const choice of scopes(selected)){
      const tab=button(t(({staged:"Staged",working:"Working tree",untracked:"Untracked",base:"Local comparison"})[choice]),"git-scope",()=>{
        scope=choice;offset=0;backOffsets=[];renderSelection();loadDiff();
      });
      tab.setAttribute("aria-pressed",String(choice===scope));
      const data=(choice==="staged"||choice==="base")?selected.staged:selected.working;
      if(data)tab.append(countBadge(data));
      ui.tabs.append(tab);
    }
    ui.diff.replaceChildren();ui.pagination.hidden=true;
  }
  async function loadDiff(){
    if(!ui||!ui.dialog.open)return;
    const mine=++diffEpoch;
    diffAbort?.abort();diffAbort=new AbortController();
    ui.diff.replaceChildren();ui.pagination.hidden=true;ui.nextOffset=null;
    if(!selected||!scope){setMessage(t("Choose a changed file"));return;}
    if(selected.diff_available===false){setMessage(t("Diff is restricted for this path"));return;}
    setMessage(t("Loading diff…"));
    try {
      const data=await installState.api("/desktop/git/diff",{method:"POST",body:{path:selected.path,scope,offset,limit:300},signal:diffAbort.signal});
      if(mine!==diffEpoch||!ui.dialog.open)return;
      const lines=Array.isArray(data.lines)?data.lines:[];
      const table=el("div","git-diff-table");
      for(const row of lines){
        // No innerHTML: diff source and paths cannot become executable markup.
        const kind=["add","del","context","hunk","meta"].includes(row.kind)?row.kind:"meta";
        const line=el("div","git-diff-line "+kind);
        line.append(el("span","git-line-no",num(row.old)?row.old:""),
                    el("span","git-line-no",num(row.new)?row.new:""),
                    el("code","git-line-code",String(row.text??"")+(row.truncated?" …":"")));
        table.append(line);
      }
      ui.diff.append(table);ui.diff.scrollTop=0;ui.diff.scrollLeft=0;
      const notes=[];
      if(data.truncated)notes.push(t("Diff preview reached the safe size limit"));
      if(lines.some(l=>l.truncated))notes.push(t("Some lines are shortened"));
      if(!lines.length)notes.push(t("No diff in this scope"));
      setMessage(notes.join(" · "));
      if(lines.length){
        ui.pageText.textContent=t("Lines")+" "+(data.offset+1)+"–"+(data.offset+lines.length)+" "+t("of")+" "+data.total_lines;
        ui.nextOffset=data.next_offset;
        ui.prev.disabled=!backOffsets.length;ui.next.disabled=!num(ui.nextOffset);
        ui.pagination.hidden=false;
      }
    } catch(error){
      if(mine!==diffEpoch||error.name==="AbortError")return;
      setMessage(safeLabel(error.message||t("Git is unavailable")));
    }
  }
  function install(options) {
    if(!options?.api||!options.branch||!options.panel)return;
    installState=options;
  }
  global.AccordGit={install,update,openReview,closeReview:()=>ui?.dialog.open&&ui.dialog.close()};
  if(typeof module!=="undefined"&&module.exports)module.exports={safeLabel,scopes,counts,fileCode};
})(globalThis);
