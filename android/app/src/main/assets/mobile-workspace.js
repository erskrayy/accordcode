/* Fixed client-owned controls. No page data is used as HTML, and the native
   host accepts the private navigation schemes only from a top-level user click
   on its current trusted workspace origin. Return false to retain native
   navigation on older/incompatible server pages. */
(function () {
  const toolbar = document.querySelector('.topbar');
  const sidebar = document.querySelector('#sidebar');
  const title = document.querySelector('#session-title');
  if (!toolbar || !sidebar || !title) return false;
  function link(id, href, label, icon) {
    const a = document.createElement('a');
    a.id = id;
    a.className = 'mobile-work-action';
    a.href = href;
    a.title = label;
    a.setAttribute('aria-label', label);
    if (icon) {
      const ns = 'http://www.w3.org/2000/svg';
      const svg = document.createElementNS(ns, 'svg');
      svg.setAttribute('viewBox', '0 0 24 24');
      svg.setAttribute('aria-hidden', 'true');
      const path = document.createElementNS(ns, 'path');
      path.setAttribute('d', icon);
      svg.appendChild(path);
      a.appendChild(svg);
    } else a.textContent = label;
    return a;
  }
  if (!document.getElementById('android-workspaces')) {
    const a = link('android-workspaces', 'accordcode://workspaces', 'Workspaces', 'M19 12H5m7-7-7 7 7 7');
    a.appendChild(document.createTextNode('Workspaces'));
    const rail = sidebar.querySelector('.rail');
    if (rail) rail.after(a); else sidebar.prepend(a);
  }
  if (!document.getElementById('android-native-settings')) {
    const a = link('android-native-settings', 'accordcode://settings', 'App settings',
      'M9 3h6l1 3 3 1 2 4-2 2 1 3-3 3-3-1-2 3h-4l-2-3-3 1-3-3 1-3-2-2 2-4 3-1zM15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0');
    const details = toolbar.querySelector('#details');
    if (details) details.after(a); else toolbar.append(a);
  }
  const model = document.querySelector('#model-open'), select = document.querySelector('#model-select');
  if (model && select && !document.getElementById('android-connect-model')) {
    const a = link('android-connect-model','accordcode://connections','Connect model',null);
    a.hidden = true;
    model.after(a);
    function refresh() {
      const available = Array.from(select.options).some(option => option.value && !option.disabled);
      const admin = document.body.classList.contains('android-native');
      const connect = admin && !available;
      model.classList.toggle('android-no-model', connect);
      a.hidden = !connect;
    }
    const observer = new MutationObserver(refresh);
    observer.observe(select, {childList:true, subtree:true, attributes:true});
    refresh();
  }
  const intro = document.querySelector('.intro-identity');
  if (intro && !document.getElementById('android-intro-mark')) {
    const ns = 'http://www.w3.org/2000/svg';
    const svg = document.createElementNS(ns, 'svg');
    svg.id = 'android-intro-mark';
    svg.setAttribute('viewBox','0 0 32 32');
    svg.setAttribute('aria-hidden','true');
    const path = document.createElementNS(ns, 'path');
    path.setAttribute('d','M4 26 15 5h5L9 26zm10 0 7-13 7 13h-5l-2-4-2 4z');
    svg.appendChild(path); intro.prepend(svg);
  }
  const taskMenu=document.querySelector('#task-menu');
  if(taskMenu&&!document.getElementById('android-task-settings')){
    taskMenu.appendChild(link('android-task-settings','accordcode://settings','App settings',null));
    const fork=document.createElement('button');fork.type='button';fork.id='android-task-fork';fork.textContent='Fork task';
    fork.addEventListener('click',()=>{taskMenu.hidePopover?.();document.querySelector('#fork')?.click();});
    taskMenu.appendChild(fork);
  }
  const sidebarPath=toolbar.querySelector('#open-sidebar svg path');
  if(sidebarPath)sidebarPath.setAttribute('d','M15 10H4m5-5-5 5 5 5');
  const shell=document.querySelector('#app-shell'), main=document.querySelector('.main');
  const composer=document.querySelector('#composer'), options=document.querySelector('.options');
  if (composer && options && options.parentElement!==composer) {
    // One surface: prompt above the model, mode and send controls.
    composer.appendChild(options);
    options.addEventListener('keydown', e => { if(e.key==='Enter' && e.target.matches('input,select')) e.preventDefault(); });
  }
  if (!document.getElementById('android-project-home') && shell && main) {
    const home = link('android-project-home','accordcode://workspaces','Workspaces',null);
    home.textContent='';
    const ns='http://www.w3.org/2000/svg', mark=document.createElementNS(ns,'svg'), path=document.createElementNS(ns,'path');
    mark.setAttribute('viewBox','0 0 32 32');mark.setAttribute('aria-hidden','true');
    path.setAttribute('d','M4 26 15 5h5L9 26zm10 0 7-13 7 13h-5l-2-4-2 4z');
    mark.appendChild(path);home.appendChild(mark);toolbar.prepend(home);
    const homeSlot=document.querySelector('.task-intro');
    const heading=sidebar.querySelector('.folder-heading'), find=sidebar.querySelector('.find');
    if(heading&&find){
      const label=heading.querySelector('.folders-title'); if(label)label.textContent='Projects';
      const toggle=document.createElement('button');toggle.type='button';toggle.id='android-project-search';toggle.setAttribute('aria-label','Search projects');
      const ns='http://www.w3.org/2000/svg',svg=document.createElementNS(ns,'svg'),path=document.createElementNS(ns,'path');
      svg.setAttribute('viewBox','0 0 24 24');path.setAttribute('d','M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14zm5 12 4 4');svg.appendChild(path);toggle.appendChild(svg);
      heading.insertBefore(toggle,heading.querySelector('#archive-view'));
      toggle.addEventListener('click',()=>{sidebar.classList.toggle('android-search-open');if(sidebar.classList.contains('android-search-open'))find.querySelector('input')?.focus();});
      sidebar.insertBefore(heading,find);
    }
    function syncHome(){
      const isHome=homeSlot && !shell.classList.contains('active-chat') && !shell.classList.contains('reviewing');
      if(isHome){
        if(sidebar.parentElement!==homeSlot)homeSlot.appendChild(sidebar);
        sidebar.classList.add('android-project-list');
        if(!shell.classList.contains('android-project-home-view'))shell.classList.add('android-project-home-view');
      }else{
        if(sidebar.parentElement!==shell){shell.insertBefore(sidebar,main);sidebar.classList.remove("open");}
        sidebar.classList.remove('android-project-list');
        if(shell.classList.contains('android-project-home-view'))shell.classList.remove('android-project-home-view');
      }
    }
    const observer=new MutationObserver(syncHome);
    observer.observe(shell,{attributes:true,attributeFilter:['class']});
    syncHome();
  }
  const changes=document.querySelector('#changes'), messages=document.querySelector('#messages');
  const wrap=document.querySelector('.compose-area');
  if(changes && messages && wrap && !document.getElementById('android-review-strip')){
    const strip=document.createElement('div');strip.id='android-review-strip';strip.hidden=true;
    const label=document.createElement('span');
    const review=document.createElement('button');review.type='button';review.textContent='Review';
    review.addEventListener('click',()=>{
      if(!shell?.classList.contains('inspecting'))document.querySelector('#details')?.click();
      document.querySelector('#environment')?.focus();
    });
    strip.append(label,review);wrap.prepend(strip);
    function refreshReview(){
      const count=messages.querySelectorAll('.diff').length;
      strip.hidden=!count;
      label.textContent=count===1?'1 change':count+' changes';
    }
    const observer=new MutationObserver(refreshReview);
    observer.observe(changes,{childList:true,subtree:true});refreshReview();
  }
  document.documentElement.classList.add('android-workspace-ready');
  return true;
})()
