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
          emit('council_done',{role:'planner',phase:'planner',status:'completed',text:'Plan final',reasoning:'fixture reasoning',elapsed_ms:2100,metrics:{model:'mock-model',ttft_ms:450,tps:41.3,input_tokens:300,output_tokens:90}});
          emit('council_start',{role:'critic',phase:'critic',model:'mock-model',read_only:true});
          emit('council_done',{role:'critic',phase:'critic',status:'completed',text:'APPROVE'});
          if(fx.sent.mode==='council') {emit('finished',{ok:true,interrupted:false,text:'Plan mode: stopped after planning; no files were changed.'});fx.stream.close();return;}
          emit('council_start',{role:'implementer',phase:'implementer',model:'mock-model',read_only:false});
          emit('tool_start',{id:'tool1',name:'write_file',input:{path:'fixture.txt'}});
          emit('permission_request',{request_id:'fixture-perm',tool:'write_file',description:'Write fixture.txt only?'});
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
  await wait("Council tool permission","document.querySelector('.permission-box[open]') && document.querySelectorAll('.council-grid > article').length===4");
  await wait("winter effects hidden during work", "getComputedStyle(document.querySelector('.winter-weather')).display==='none'");
  await wait("planner metrics and hidden reasoning","document.querySelector('[data-role=planner] .council-metrics').textContent.includes('41.3 t/s') && !document.querySelector('[data-role=planner] .council-phase').open && !document.querySelector('#messages > .message.assistant')");
  await cdp.evaluate("document.querySelector('.permission-box [data-decision=allow]').click()");
  await wait("Council result","document.querySelector('.council-result')?.textContent.includes('Implemented fixture safely') && document.querySelector('.council-report').textContent.includes('Council report · fixture') && document.querySelector('.council-run-status').textContent==='Completed'");
  if (!(await cdp.evaluate("window.fixture.approval===1 && window.fixture.decision==='allow' && document.querySelectorAll('.council-agent[data-status=completed]').length===4"))) throw Error("Council approvals or completed role count incorrect");
  await wait("Council mode remains Council","document.querySelector('#mode-select [value=write]').disabled && !document.querySelector('#mode-select [value=council]').disabled");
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
  await cdp.evaluate(`document.querySelector('#mode-select').value='council';document.querySelector('#mode-select').dispatchEvent(new Event('change'));document.querySelector('#prompt-input').value='Plan only';document.querySelector('#prompt-input').dispatchEvent(new Event('input'));document.querySelector('#composer').requestSubmit()`);
  await wait("read-only run result","document.querySelector('[data-run=council-fixture-plan] .council-result')?.textContent.includes('Plan final') && document.querySelectorAll('[data-run=council-fixture-plan] .council-agent[data-status=skipped]').length===2");
  if (!(await cdp.evaluate("window.fixture.approval===1 && !document.querySelector('[data-run=council-fixture-plan] .permission-box')"))) throw Error("Plan-only must not run implementer or request permission");
  // Jump between the saved user prompt and the new read-only request; the
  // user's unsent draft and the Council mode must remain unchanged.
  await cdp.evaluate("const container=document.querySelector('#messages');container.scrollTop=container.scrollHeight;true");
  await wait("prompt navigation visible", "!document.querySelector('#prompt-nav').hidden && document.querySelector('#prompt-position').textContent==='2 / 2'");
  await cdp.evaluate("document.querySelector('#prompt-input').value='Keep draft';document.querySelector('#prompt-input').dispatchEvent(new Event('input'));document.querySelector('#prompt-prev').click()");
  await wait("previous prompt and draft retained", "document.querySelector('#prompt-position').textContent==='1 / 2' && document.querySelector('#prompt-prev').disabled && document.querySelector('#prompt-input').value==='Keep draft'");
  await cdp.evaluate("document.querySelector('#prompt-next').click()");
  await wait("next prompt and mode retained", "document.querySelector('#prompt-position').textContent==='2 / 2' && document.querySelector('#prompt-next').disabled && document.querySelector('#mode-select').value==='council' && document.querySelector('#prompt-input').value==='Keep draft'");
  await cdp.send("Emulation.setDeviceMetricsOverride",{width:390,height:844,deviceScaleFactor:1,mobile:true});
  await wait("responsive Council grid","getComputedStyle(document.querySelector('.council-grid')).gridTemplateColumns.split(' ').length===1");
  console.log("COUNCIL_UI_CDP_OK");
}
