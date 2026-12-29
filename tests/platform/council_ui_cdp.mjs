// Council browser fixture uses the real bundled UI and authenticated session
// endpoint. Agent events and permission responses are synthetic (no provider keys).
export async function councilUiSmoke(cdp,waitFor) {
  const wait=(label,expression)=>waitFor(cdp,label,expression);
  await cdp.evaluate(`window.originalFetch=window.fetch.bind(window);
    window.fixture={id:'council-fixture',approval:0,completed:false,seq:0};
    const fx=window.fixture;
    const emit=(type,body={})=>fx.stream.enqueue(new TextEncoder().encode('id: '+(++fx.seq)+'\\nevent: '+type+'\\ndata: '+JSON.stringify({type,prompt_id:fx.id,...body})+'\\n\\n'));
    window.fetch=async (path,options={})=>{
      if(String(path).endsWith('/messages') && options.method==='POST'){
        fx.sent=JSON.parse(options.body);if(fx.completed){fx.id='council-fixture-plan';fx.seq=0;}fx.session=String(path).split('/')[4];return Response.json({prompt_id:fx.id});
      }
      if(String(path).includes('/events?') && fx.sent){
        const body=new ReadableStream({start(controller){fx.stream=controller;
          emit('council_start',{role:'planner',phase:'planner',model:'mock-model',read_only:true});
          emit('reasoning_delta',{text:'fixture long thinking '.repeat(400)});
          emit('text_delta',{text:'Initial plan'});
          emit('council_done',{role:'planner',phase:'planner',status:'completed',text:'Model plan '+String.fromCharCode(96).repeat(3)+'json '+JSON.stringify({steps:['Plan final','Check repository {literal}'],files_to_touch:['fixture.txt'],risks:['<script>Review change</script>']})+String.fromCharCode(96).repeat(3),reasoning:'fixture reasoning',elapsed_ms:2100,metrics:{model:'mock-model',observed_ttft_ms:450,text_tokens_per_second:41.3,input_tokens:300,output_tokens:90}});
          emit('council_start',{role:'critic',phase:'critic',model:'mock-model',read_only:true});
          emit('council_done',{role:'critic',phase:'critic',status:'completed',text:'REVISE: check scope'});
          emit('council_start',{role:'planner',phase:'revision',model:'mock-model',read_only:true});
          fx.releaseRevision=()=>{
          emit('council_done',{role:'planner',phase:'revision',status:'completed',text:JSON.stringify({steps:['Plan final revised'],files_to_touch:['fixture.txt'],risks:['Confirm with user']}),metrics:{model:'mock-model',observed_ttft_ms:450,text_tokens_per_second:41.3,input_tokens:300,output_tokens:90}});
          if(fx.sent.mode==='council') {emit('finished',{ok:true,interrupted:false,text:'Plan mode: stopped after planning; no files were changed.'});fx.stream.close();return;}
          emit('council_start',{role:'implementer',phase:'implementer',model:'mock-model',read_only:false});
          emit('tool_start',{id:'tool1',name:'write_file',input:{path:'fixture.txt'}});
          emit('permission_request',{request_id:'fixture-perm',tool:'write_file',description:'Write fixture.txt only?'});
          };
        }});
        return new Response(body,{headers:{'Content-Type':'text/event-stream'}});
      }
      if(String(path).includes('/permissions/fixture-perm') && options.method==='POST'){
        fx.approval++;fx.decision=JSON.parse(options.body).decision;
        setTimeout(()=>{
          emit('tool_result',{id:'tool1',name:'write_file',output:'fixture only',is_error:false});
          emit('text_delta',{text:'Implementation summary'});
          emit('council_done',{role:'implementer',phase:'implementer',status:'completed',text:'Implemented fixture safely.'});
          emit('diff',{text:'+fixture'});
          emit('council_start',{role:'reviewer',phase:'reviewer',model:'mock-model',read_only:true});
          emit('council_done',{role:'reviewer',phase:'reviewer',status:'completed',text:'APPROVE'});
          fx.completed=true;
          emit('finished',{ok:true,interrupted:false,text:'Council report · fixture'});
          fx.stream.close();
        },100);
        return Response.json({ok:true});
      }
      const response=await window.originalFetch(path,options);
      if(fx.readOnly && String(path).endsWith('/desktop/workspace')) {const info=await response.json();info.sandbox='read-only';return Response.json(info);}
      if(fx.completed && String(path).endsWith('/sessions/'+fx.session) && (!options.method||options.method==='GET')){
        const detail=await response.json();
        detail.session.has_council=true;
        detail.context={used_tokens:50000,limit_tokens:200000,input_tokens:50000,output_tokens:1200,cached_input_tokens:10000,message_count:5,tool_count:1};
        detail.messages=[{role:'user',turn:1,content:'Council fixture'},{role:'council',turn:1,council_role:'planner',phase:'planner',status:'completed',content:'Saved plan',reasoning:'Saved reasoning',metrics:{model:'mock-model',ttft_ms:100,tps:44,input_tokens:22,output_tokens:9}},{role:'council',turn:1,council_role:'critic',phase:'critic',status:'completed',content:'APPROVE'},{role:'council',turn:1,council_role:'implementer',phase:'implementer',status:'completed',content:'Saved implementation'},{role:'council',turn:1,council_role:'reviewer',phase:'reviewer',status:'completed',content:'APPROVE'}];return Response.json(detail);
      }
      return response;
    };`);
  await cdp.evaluate("document.querySelector('#new-chat').click()");
  await wait("new Council task","!document.querySelector('#model-select').disabled && document.querySelector('.session-item.active')?.textContent.includes('New task')");
  await cdp.evaluate(`document.querySelector('#mode-select').value='council-write';document.querySelector('#mode-select').dispatchEvent(new Event('change'));document.querySelector('#prompt-input').value='Council fixture';document.querySelector('#prompt-input').dispatchEvent(new Event('input'));document.querySelector('#composer').requestSubmit()`);
  await wait("revision is the only active role", "document.querySelectorAll('.council-agent[data-live]').length===1 && document.querySelector('[data-role=planner] [data-active]').dataset.agent==='revision/planner' && !document.querySelector('[data-role=planner] .council-phase').open && document.querySelector('[data-role=critic]').dataset.status==='completed'");
  const activeBorder=await cdp.evaluate(`(()=>{const a=document.querySelector('[data-role=planner]'),b=document.querySelector('[data-role=critic]');return getComputedStyle(a).borderColor!==getComputedStyle(b).borderColor && getComputedStyle(b).boxShadow==='none';})()`);
  if (!activeBorder) throw Error("Only actual active role should have a colored outline");
  if (process.env.COUNCIL_ACTIVE_SCREENSHOT) {
    const {data}=await cdp.send("Page.captureScreenshot",{format:"png"});
    const {writeFileSync}=await import("node:fs");
    writeFileSync(process.env.COUNCIL_ACTIVE_SCREENSHOT,Buffer.from(data,"base64"));
  }
  await cdp.evaluate("window.fixture.releaseRevision()");
  await wait("Council tool permission","document.querySelector('.permission-box[open]') && document.querySelectorAll('.council-grid > article').length===4");
  await wait("winter effects hidden during work", "getComputedStyle(document.querySelector('.winter-weather')).display==='none'");
  await wait("planner metrics and hidden reasoning","document.querySelector('[data-role=planner] .council-metrics').textContent.includes('41.3 output tok/s') && !document.querySelector('[data-role=planner] .council-phase').open && !document.querySelector('#messages > .message.assistant')");
  await wait("only implementer highlighted and previous phases folded","document.querySelectorAll('.council-agent[data-live]').length===1 && document.querySelector('[data-role=implementer]').hasAttribute('data-live') && document.querySelectorAll('[data-role=planner] .council-phase').length===2 && [...document.querySelectorAll('[data-role=planner] .council-phase')].every(phase=>!phase.open)");
  await wait("structured plan, not raw JSON", "document.querySelector('[data-role=planner] .council-answer ol li')?.textContent==='Plan final' && document.querySelector('[data-role=planner] .council-answer').textContent.includes('<script>Review change</script>') && !document.querySelector('[data-role=planner] .council-answer script') && !document.querySelector('.council-preview')");
  await wait("permission actually visible", `(()=>{const b=document.querySelector(".permission-box [data-decision=allow]");const r=b.getBoundingClientRect();return r.width>0 && r.height>0 && b.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));})()`);
  await cdp.evaluate("document.querySelector('.permission-box [data-decision=allow]').click()");
  await wait("Council result","document.querySelector('.council-result')?.textContent.includes('Implemented fixture safely') && document.querySelector('.council-report').textContent.includes('Council report · fixture') && document.querySelector('.council-run-status').textContent==='Completed' && document.querySelector('.council-run-title .council-report') && !document.querySelector('.council-report').open && !document.querySelector('.council-agent[data-live]') && document.querySelectorAll('.council-answer').length===5 && [...document.querySelectorAll('.council-answer')].filter(a=>a.textContent.includes('Implemented fixture safely.')).length===1");
  if (!(await cdp.evaluate("window.fixture.approval===1 && window.fixture.decision==='allow' && document.querySelectorAll('.council-agent[data-status=completed]').length===4"))) throw Error("Council approvals or completed role count incorrect");
  await wait("Council mode remains Council","document.querySelector('#mode-select [value=write]').disabled && document.querySelector('#mode-select [value=council]').hidden && !document.querySelector('#mode-select [value=council-write]').disabled");
  const dims=await cdp.evaluate(`(()=>{const grid=document.querySelector('.council-grid');return {cols:getComputedStyle(grid).gridTemplateColumns.split(' ').length,width:grid.scrollWidth,client:grid.clientWidth};})()`);
  if(dims.cols!==2||dims.width>dims.client+2) throw Error("Desktop grid: "+JSON.stringify(dims));
  if (process.env.COUNCIL_SCREENSHOT) {
    await cdp.evaluate("document.querySelector('#messages').scrollTop=0");
    const {data}=await cdp.send("Page.captureScreenshot",{format:"png"});
    const {writeFileSync}=await import("node:fs");
    writeFileSync(process.env.COUNCIL_SCREENSHOT,Buffer.from(data,"base64"));
  }
  await cdp.evaluate("document.querySelector('.session-item.active').click()");
  await wait("saved Council history reconstructed","document.querySelector('[data-run=saved-1] .council-result')?.textContent.includes('Saved implementation') && document.querySelector('[data-run=saved-1] [data-role=planner] .council-thinking pre').textContent==='Saved reasoning'");
  await cdp.evaluate("document.querySelector('#context-open').click()");
  await wait("context uses reported usage", "document.querySelector('#context-panel [role=meter]')?.getAttribute('aria-valuenow')==='25' && document.querySelector('#context-open').textContent==='25%'");
  if (process.env.CONTEXT_SCREENSHOT) {
    await new Promise(resolve=>setTimeout(resolve,250));
    const {data}=await cdp.send("Page.captureScreenshot",{format:"png"});
    const {writeFileSync}=await import("node:fs");
    writeFileSync(process.env.CONTEXT_SCREENSHOT,Buffer.from(data,"base64"));
  }
  await cdp.evaluate("document.querySelector('#context-open').click()");
  await cdp.evaluate("window.fixture.readOnly=true;window.dispatchEvent(new Event('focus'))");
  await wait("enforced read-only workspace", "!document.querySelector('#mode-select [value=council]').hidden && document.querySelector('#mode-select [value=council-write]').disabled && document.querySelector('#mode-select').value==='council'");
  await cdp.evaluate(`document.querySelector('#mode-select').value='council';document.querySelector('#mode-select').dispatchEvent(new Event('change'));document.querySelector('#prompt-input').value='Plan only';document.querySelector('#prompt-input').dispatchEvent(new Event('input'));document.querySelector('#composer').requestSubmit()`);
  await wait("read-only revision active", "document.querySelector('[data-run=council-fixture-plan] [data-active]')?.dataset.agent==='revision/planner'");
  await cdp.evaluate("window.fixture.releaseRevision()");
  await wait("read-only run result","document.querySelector('[data-run=council-fixture-plan] .council-result')?.textContent.includes('Plan final revised') && document.querySelector('[data-run=council-fixture-plan] .council-result ol li')?.textContent==='Plan final revised' && document.querySelectorAll('[data-run=council-fixture-plan] .council-agent[data-status=skipped]').length===2");
  if (!(await cdp.evaluate("window.fixture.approval===1 && !document.querySelector('[data-run=council-fixture-plan] .permission-box')"))) throw Error("Plan-only must not run implementer or request permission");
  // Jump between the saved user prompt and the new read-only request; the
  // user's unsent draft and the Council mode must remain unchanged.
  await cdp.evaluate("const container=document.querySelector('#messages');container.scrollTop=container.scrollHeight;true");
  await wait("prompt navigation visible", "!document.querySelector('#prompt-nav').hidden && document.querySelector('#prompt-position').textContent==='2 / 2'");
  await cdp.evaluate("document.querySelector('#prompt-input').value='Keep draft';document.querySelector('#prompt-input').dispatchEvent(new Event('input'));document.querySelectorAll('.prompt-tick')[0].click()");
  await wait("previous prompt and draft retained", "document.querySelector('#prompt-position').textContent==='1 / 2' && document.querySelectorAll('.prompt-tick')[0].getAttribute('aria-current')==='true' && document.querySelector('#prompt-input').value==='Keep draft'");
  await cdp.evaluate("document.querySelectorAll('.prompt-tick')[1].click()");
  await wait("next prompt and mode retained", "document.querySelector('#prompt-position').textContent==='2 / 2' && document.querySelectorAll('.prompt-tick')[1].getAttribute('aria-current')==='true' && document.querySelector('#mode-select').value==='council' && document.querySelector('#prompt-input').value==='Keep draft'");
  await cdp.send("Emulation.setDeviceMetricsOverride",{width:390,height:844,deviceScaleFactor:1,mobile:true});
  await wait("responsive Council grid","getComputedStyle(document.querySelector('.council-grid')).gridTemplateColumns.split(' ').length===1");
  console.log("COUNCIL_UI_CDP_OK");
}
