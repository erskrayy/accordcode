// Actual desktop shared frontend, actual Rust HTTP API and local mock MCP endpoint.
export async function mcpSmoke(cdp,waitFor,endpoint) {
  const wait=(desc,expr)=>waitFor(cdp,desc,expr);
  const ev=expr=>cdp.evaluate(expr);
  const click=label=>ev(`[...document.querySelectorAll('#settings-body button')].find(b=>b.textContent===${JSON.stringify(label)}&&!b.disabled).click()`);
  const page=key=>ev(`document.querySelector('#settings-nav [data-page=${key}]').click()`);
  const field=(label,value)=>ev(`(()=>{const l=[...document.querySelectorAll('#settings-body label')].find(e=>e.firstChild.textContent.trim()===${JSON.stringify(label)});const e=l.querySelector('input,textarea,select');e.value=${JSON.stringify(value)};e.dispatchEvent(new Event(e.tagName==='SELECT'?'change':'input'));})()`);
  const body='document.querySelector("#settings-body").textContent';
  const visible=(desc,label)=>wait(desc,`${body}.includes(${JSON.stringify(label)})`);
  const confirm=()=>click('Confirm');
  const done=()=>wait('settings not busy',`!document.querySelector('#settings').inert && document.querySelector('#save-status').textContent===''`);
  await cdp.send('Emulation.setDeviceMetricsOverride',{width:1280,height:800,deviceScaleFactor:1,mobile:false});
  await ev("document.querySelector('#profile').click();document.querySelector('#settings-open').click()");
  await wait('settings open',"document.querySelector('#settings').open");
  await page('mcp');await visible('MCP loaded','Import MCP configuration');
  // Initial untrusted workspace cannot test.
  await visible('untrusted unavailable','Trust the workspace');
  // Import actual JSON with a malicious-looking env field; no auto-run or save.
  await field('Configuration text',JSON.stringify({mcpServers:{fixture:{type:'http',url:endpoint,enabled:true},secret:{command:'/bin/echo',env:{TOKEN:'SYNTHETIC_SECRET_MUST_NOT_LEAK'}}}}));
  await click('Preview import');await visible('preview candidates','Import candidates: 1');
  await visible('secret entry skipped','Skipped (including duplicates): 1');
  if(await ev("document.querySelector('#settings-body').innerText.includes('SYNTHETIC_SECRET_MUST_NOT_LEAK')"))throw Error('Secret echoed');
  await click('Add disabled drafts');await visible('unsaved draft','Unsaved changes');
  await click('Save MCP configuration');await click('Cancel');await visible('cancel leaves draft','Unsaved changes');
  await click('Save MCP configuration');await confirm();await done();await visible('saved disabled','Disabled');
  await page('trust');await visible('trust loaded','Trust current folder');await click('Trust current folder');await confirm();await visible('trusted','Folder trusted');
  await page('mcp');await visible('saved fixture','fixture');
  await wait('native credential link exact saved revision',`/^accordcode:\\/\\/mcp-auth\\/fixture\\?revision=[a-f0-9]{64}$/.test(document.querySelector('a[href^=\"accordcode://mcp-auth/\"]')?.getAttribute('href')||'')`);
  await wait('no web credential input',`![...document.querySelectorAll('#settings-body label')].some(l=>l.firstChild?.textContent.includes('keyring reference'))`);
  await click('Enable server');await confirm();await done();
  await click('Test saved server');await click('Cancel');
  await click('Test saved server');await confirm();await visible('connection tested','Connection verified.');
  await visible('protocol','2025-11-25');await visible('tools','Tools · 2');await visible('resources','Resources · 1');await visible('prompts','Prompts · 1');await visible('sanitized','Sanitized diagnostic log');
  if(process.env.ACCORDCODE_TEST_SCREENSHOTS){const {writeFileSync}=await import('node:fs');const shot=await cdp.send('Page.captureScreenshot',{format:'png'});writeFileSync(process.env.ACCORDCODE_TEST_SCREENSHOTS+'/mcp-settings.png',Buffer.from(shot.data,'base64'));await ev(`document.querySelector('#settings-body details').scrollIntoView({block:'center'})`);await new Promise(r=>setTimeout(r,150));const detail=await cdp.send('Page.captureScreenshot',{format:'png'});writeFileSync(process.env.ACCORDCODE_TEST_SCREENSHOTS+'/mcp-capabilities.png',Buffer.from(detail.data,'base64'));}
  await visible('enabled','Enabled');
  await field('Server endpoint (HTTPS or loopback HTTP)',endpoint.replace('/mcp','/redirect'));
  await click('Save MCP configuration');await confirm();await done();await visible('edited disabled','Disabled');
  await click('Enable server');await confirm();await done();
  await click('Test saved server');await confirm();await visible('safe HTTP error','MCP HTTP request rejected');
  await field('Server endpoint (HTTPS or loopback HTTP)',endpoint.replace('/mcp','/slow-discovery'));
  await click('Save MCP configuration');await confirm();await done();
  await click('Enable server');await confirm();await done();
  await click('Test saved server');await confirm();await visible('connection testing','Cancel connection test');
  await new Promise(resolve=>setTimeout(resolve,300));await click('Cancel connection test');await visible('test cancelled','MCP cancelled');await done();
  await field('Server endpoint (HTTPS or loopback HTTP)',endpoint);
  await click('Save MCP configuration');await confirm();await done();
  await click('Enable server');await confirm();await done();await click('Disable server');await confirm();await done();await visible('disabled','Disabled');
  // Add independent Codex fixture, fail closed for credentials, preserve first server.
  await ev(`(()=>{const el=[...document.querySelectorAll('#settings-body select')].find(e=>[...e.options].some(o=>o.value==='codex'));el.value='codex';el.dispatchEvent(new Event('change'));})()`);
  await field('Configuration text','[mcp_servers.local]\ncommand="/bin/true"\n[mcp_servers.token]\nurl="https://example.test/mcp"\nbearer_token_env_var="SECRET_ENV_NAME"');
  await click('Preview import');await visible('Codex parsed','Import candidates: 1');await click('Add disabled drafts');await click('Save MCP configuration');await confirm();await done();await visible('local imported','local');
  await cdp.send('Emulation.setDeviceMetricsOverride',{width:390,height:844,deviceScaleFactor:1,mobile:false});
  await wait('narrow Settings fits',"document.querySelector('#settings').scrollWidth<=391 && document.querySelector('#settings-body').scrollWidth<=document.querySelector('#settings-body').clientWidth+1");
  await ev(`[...document.querySelectorAll('#settings-body .settings-card')].find(e=>e.querySelector('strong').textContent==='local').querySelector('.settings-actions button:last-child').click()`);
  await click('Save MCP configuration');await confirm();await done();
  console.log('MCP_CDP_OK: import, no secret echo, cancel, save, trust, discovery, failure, enable, edit-disable, delete, narrow UI');
}
