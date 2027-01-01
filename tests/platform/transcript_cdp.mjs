// Real bundled UI with simulated agent stream. No provider request/credentials.
// Tool IDs, response indexes, permission states, saved transcript and replay
// deliberately exercise the same protocol as platform/runner.rs.
export async function transcriptSmoke(cdp,waitFor) {
 const wait=(label,expression)=>waitFor(cdp,label,expression);
 await cdp.evaluate(`window.origFetch=fetch.bind(window);
 window.fx={id:'prompt-fixture',seq:0,approved:0,complete:false,session:null,replay:false,events:[]};
 const fx=window.fx;
 const noticeText='DeepSeek live reasoning is shown when the exact provider stream is available. Exact in-memory replay is not saved. Older/restarted history uses non-thinking compatibility.';
 const saved=[
  {role:'user',turn:1,content:'Inspect fixture'},
  {role:'assistant',turn:1,content:'I will inspect first.',reasoning:'First thought',tool_calls:[{id:'call-a',name:'write_file',input:{path:'example.py',content:'def main():\\n    print(\"Hello fixture\")'}},{id:'call-b',name:'write_file',input:{path:'example.py'}}]},
  {role:'tool',turn:1,id:'call-a',name:'write_file',content:'synthetic output',diff:'--- a/example.py\\n+++ b/example.py\\n@@ -1 +1,2 @@\\n+def main():\\n+    print(\"Hello fixture\")',is_error:false},
  {role:'tool',turn:1,id:'call-b',name:'write_file',content:'fixture failure',is_error:true},
  {role:'assistant',turn:1,content:'',reasoning:'Second thought',tool_calls:[{id:'call-a',name:'bash',input:{command:'echo again'}}]},
  {role:'tool',turn:1,id:'call-a',name:'bash',content:'second execution',is_error:false},
  {role:'assistant',turn:1,content:'Final fixture answer.',reasoning:'Final thought',tool_calls:[],metrics:{estimated:false,text_tokens_per_second:32,observed_ttft_ms:140,reasoning_chars_per_second:8}},
  {role:'notice',turn:1,content:noticeText}
 ];
 const emit=(type,body={})=>{
  const event='id: '+(++fx.seq)+'\\nevent: '+type+'\\ndata: '+JSON.stringify({type,prompt_id:fx.id,...body})+'\\n\\n';
  fx.events.push(event);fx.stream.enqueue(new TextEncoder().encode(event));
 };
 window.fetch=async(path,options={})=>{
 const url=String(path);
 if(url.endsWith('/messages')&&options.method==='POST'){
   fx.session=url.split('/')[4];if(fx.cancelScenario){fx.id='prompt-cancel';fx.seq=0;fx.events=[];fx.complete=false;fx.pending=false;}else fx.pending=true;return Response.json({prompt_id:fx.id});
 }
 if(url.includes('/events?')&&fx.session){
   if(fx.replayStream){fx.replayStream=false;return new Response(new ReadableStream({start(c){for(const event of fx.events)c.enqueue(new TextEncoder().encode(event));c.close();}}));}
   return new Response(new ReadableStream({start(c){
      fx.stream=c;
      if(fx.cancelScenario){emit('tool_start',{response_index:0,id:'call-c',name:'bash',input:{command:'synthetic wait'}});return;}
      emit('notice',{text:noticeText});
      emit('reasoning_delta',{response_index:0,text:'First thought'});
      emit('text_delta',{response_index:0,text:'I will inspect first.'});
      emit('message_complete',{response_index:0,text:'I will inspect first.',reasoning:'First thought',tool_calls:saved[1].tool_calls});
      emit('tool_start',{response_index:0,id:'call-a',name:'write_file',input:saved[1].tool_calls[0].input});
      emit('permission_request',{response_index:0,request_id:'perm-a',call_id:'call-a',tool:'write_file',description:'Proposed change (fixture)\\n'+saved[2].diff});
   }}));
 }
 if(url.endsWith('/cancel')&&options.method==='POST'&&fx.cancelScenario){setTimeout(()=>{fx.complete=true;emit('finished',{ok:false,interrupted:true,text:''});fx.stream.close();},80);return Response.json({cancelled:true});}
 if(url.includes('/permissions/perm-a')&&options.method==='POST'){
   fx.approved++;fx.pending=false;fx.decision=JSON.parse(options.body).decision;
   setTimeout(()=>{
      emit('permission_resolved',{response_index:0,request_id:'perm-a',call_id:'call-a',accepted:true});
      emit('tool_result',{response_index:0,id:'call-a',name:'write_file',output:'synthetic output',diff:saved[2].diff,is_error:false});
      emit('tool_start',{response_index:0,id:'call-b',name:'write_file',input:saved[1].tool_calls[1].input});
      emit('tool_result',{response_index:0,id:'call-b',name:'write_file',output:'fixture failure',is_error:true});
      emit('reasoning_delta',{response_index:1,text:'Second thought'});
      emit('message_complete',{response_index:1,text:'',reasoning:'Second thought',tool_calls:saved[4].tool_calls});
      emit('tool_start',{response_index:1,id:'call-a',name:'bash',input:{command:'echo again'}});
      emit('tool_result',{response_index:1,id:'call-a',name:'bash',output:'second execution',is_error:false});
      emit('reasoning_delta',{response_index:2,text:'Final thought',reasoning_chars_per_second:8});
      emit('metrics',{response_index:2,metrics:saved[6].metrics});
      emit('text_delta',{response_index:2,text:'Final fixture answer.'});
      emit('message_complete',{response_index:2,text:'Final fixture answer.',reasoning:'Final thought',tool_calls:[]});
      fx.complete=true;emit('finished',{ok:true,interrupted:false,text:'Final fixture answer.'});fx.stream.close();
   },100);
   return Response.json({ok:true});
 }
 const response=await window.origFetch(path,options);
 if(fx.session&&url.endsWith('/sessions/'+fx.session)&&(!options.method||options.method==='GET')){
   const detail=await response.json();
   detail.turn=1;detail.messages=fx.complete?saved:[saved[0],saved[1]];
   detail.running=(!fx.complete||fx.replay)?{mode:'write',prompt_id:fx.id,pending_permissions:fx.pending?['perm-a']:[]}:null;
   if(fx.replay){fx.replayStream=true;fx.replay=false;}return Response.json(detail);
 }
 return response;
 };`);
 // Start an ordinary task with no provider access.
 await cdp.evaluate("document.querySelector('#new-chat').click()");
 await wait("new task","!document.querySelector('#model-select').disabled && document.querySelector('.session-item.active')?.textContent.includes('New task')");
 await cdp.evaluate(`document.querySelector('#prompt-input').value='Inspect fixture';document.querySelector('#prompt-input').dispatchEvent(new Event('input'));document.querySelector('#composer').requestSubmit()`);
 await wait("one pending card","document.querySelector('.permission-box[open]') && document.querySelectorAll('.turn-actions .tool-card').length===1 && document.querySelector('[data-tool-id=call-a] .tool-status').classList.contains('pending')");
 await wait("permission diff highlighted", "!!document.querySelector('.permission-box .diff-line.add .syn-keyword')");
 const capture=async name=>{if(!process.env.TRANSCRIPT_SCREENSHOTS)return;await new Promise(resolve=>setTimeout(resolve,250));const {data}=await cdp.send("Page.captureScreenshot",{format:"png"});const {writeFileSync}=await import("node:fs");writeFileSync(process.env.TRANSCRIPT_SCREENSHOTS+"/"+name,Buffer.from(data,"base64"));};
 await capture("permission.png");
 await cdp.evaluate("document.querySelector('.permission-box [data-decision=allow]').click()");
 await wait("final answer after actions",`document.querySelector('.turn-answer .content')?.textContent==='Final fixture answer.' && document.querySelectorAll('.turn-actions .tool-card').length===3 && document.querySelector('#stop-btn').hidden`);
 const verify=`(()=>{
 const view=document.querySelector('.turn-response');
 const cards=[...view.querySelectorAll('.tool-card')];
 const answer=view.querySelector('.turn-answer');
 const thinking=view.querySelector('.turn-thinking');
 return cards.map(c=>c.dataset.toolKey).join(',')==='0:call-a,0:call-b,1:call-a' && cards[2].querySelector('.tool-body').textContent.includes('second execution') && cards[2].querySelector('.tool-status').classList.contains('done') && cards[0].querySelector('.tool-status').classList.contains('done') && cards[1].querySelector('.tool-status').classList.contains('error') && cards[1].open && !thinking.open && thinking.textContent.includes('First thought') && thinking.textContent.includes('Second thought') && thinking.textContent.match(/First thought/g).length===1 && view.lastElementChild===answer && !document.querySelector('.permission-box') && view.querySelectorAll('.turn-work-note').length===1 && !answer.textContent.includes('I will inspect') && view.querySelectorAll('.turn-tool-group').length===1 && !view.querySelector('.turn-tool-group').open && view.querySelector('.tool-group-label').textContent==='Ran 1 command · 1 tool call · 1 failed' && view.querySelector('.turn-work-note').textContent.includes('I will inspect first.') && view.querySelector('.turn-reasoning-info').hidden && view.querySelector('.turn-working').hidden && window.fx.approved===1;
 })()`;
 if(!await cdp.evaluate(verify))throw Error("Live order, status or dedupe mismatch");
 await wait("real metric labels", "document.querySelector('.thinking-rate')?.textContent.includes('8.0') && document.querySelector('.response-stats')?.textContent.includes('32.0')");
 await cdp.evaluate("document.querySelector('.turn-tool-group').open=true; document.querySelector('[data-tool-id=call-a]').open=true; document.querySelector('#messages').scrollTop=0");
 await capture("transcript.png");
 await cdp.evaluate("document.querySelector('.session-item.active').click()");
 await wait("saved history",`document.querySelector('[data-turn-key=saved-1] .turn-answer .content')?.textContent==='Final fixture answer.'`);
 if(!await cdp.evaluate(verify))throw Error("Saved history order, status or dedupe mismatch");
 // Reopen an active turn whose saved transcript already contains the earlier
 // tool result and final model response; the whole retained event log replays.
 await cdp.evaluate("window.fx.replay=true;document.querySelector('.session-item.active').click()");
 await wait("replayed turn completed",`document.querySelector('[data-turn-key=prompt-fixture] .turn-answer .content')?.textContent==='Final fixture answer.' && document.querySelector('#stop-btn').hidden`);
 if(!await cdp.evaluate(verify))throw Error("Replay downgraded a tool, duplicated output or reopened permission");
 await cdp.evaluate("window.fx.cancelScenario=true;document.querySelector('#new-chat').click()");
 await wait("fresh cancellation task","!document.querySelector('#model-select').disabled && document.querySelector('.session-item.active')?.textContent.includes('New task')");
 await cdp.evaluate(`document.querySelector('#prompt-input').value='Cancel fixture';document.querySelector('#prompt-input').dispatchEvent(new Event('input'));document.querySelector('#composer').requestSubmit()`);
 await wait("incomplete running tool",`document.querySelector('[data-tool-id=call-c] .tool-status')?.classList.contains('running')`);
 await cdp.evaluate("document.querySelector('#stop-btn').click()");
 await wait("cancelled tool reconciled",`document.querySelector('[data-tool-id=call-c] .tool-status')?.classList.contains('cancelled') && document.querySelector('#stop-btn').hidden && !document.querySelector('.permission-box')`);
 if(await cdp.evaluate("!document.querySelector('.turn-answer').hidden"))throw Error("Unexpected answer fabricated after cancellation");
 console.log("TRANSCRIPT_CDP_OK");
}
