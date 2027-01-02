/** Browser regression for saved ChatGPT registrations; no live provider call. */
const [base, port] = process.argv.slice(2);
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
let target;
for (let i=0; i<100 && !target; i++) {
  try { target=(await (await fetch("http://127.0.0.1:"+port+"/json/list")).json()).find(p=>p.type==="page"); } catch {}
  if (!target) await sleep(100);
}
if (!target) throw new Error("No browser");
const ws=new WebSocket(target.webSocketDebuggerUrl);
await new Promise((resolve,reject)=>{ws.addEventListener("open",resolve,{once:true});ws.addEventListener("error",reject,{once:true});});
let id=0;
const pending=new Map(), errors=[];
ws.addEventListener("message",e=>{
  const msg=JSON.parse(e.data);
  if (msg.method==="Runtime.exceptionThrown") errors.push(msg.params.exceptionDetails.exception?.description || msg.params.exceptionDetails.text);
  const p=pending.get(msg.id);
  if(p){pending.delete(msg.id);msg.error?p.reject(msg.error):p.resolve(msg.result);}
});
function send(method,params={}) {
  const request=++id;
  return new Promise((resolve,reject)=>{pending.set(request,{resolve,reject});ws.send(JSON.stringify({id:request,method,params}));});
}
async function evaluate(expression) {
  const value=await send("Runtime.evaluate",{expression,returnByValue:true,awaitPromise:true});
  if (value.exceptionDetails) throw new Error(value.exceptionDetails.text);
  return value.result.value;
}
async function wait(label, expression) {
  for(let i=0;i<100;i++){try { if(await evaluate(expression)){console.log("PASS",label);return;} } catch {} await sleep(100);}
  throw new Error("Timed out: "+label+"; "+(await evaluate("document.body.innerText")).slice(0,800));
}
await send("Page.enable");
await send("Runtime.enable");
await send("Page.navigate",{url:base+"/#token=fixture-local-token&desktop=1&workspace=%2Ffixture"});
await wait("API default remains selected", "document.querySelector('#connection-summary').textContent.includes('API fixture') && !document.querySelector('#app-shell').hidden");
await wait("two separate visible ChatGPT model groups with shared slug", "document.querySelectorAll('#model-select optgroup[data-auth-kind=chatgpt_plan] option').length===2");
await wait("two display names from account-specific catalogs", "[...document.querySelectorAll('#model-select optgroup[data-auth-kind=chatgpt_plan] option')].map(e=>e.textContent).join(',')==='Model Alpha,Model Beta'");
await evaluate("document.querySelector('#model-open').click()");
await wait("Account picker model names", "document.querySelector('#model-results').textContent.includes('Model Alpha') && document.querySelector('#model-results').textContent.includes('Model Beta')");
await evaluate("[...document.querySelectorAll('#model-results button')].find(e=>e.textContent==='Model Beta').click()");
await wait("Explicit beta account selected", "JSON.parse(document.querySelector('#model-select').value).connection_id==='"+ "b".repeat(32)+"' && document.querySelector('#model-name').textContent==='Model Beta'");
await wait("Plan usage attribution", "!document.querySelector('#chatgpt-plan-status').hidden && document.querySelector('#chatgpt-plan-status').textContent.includes('Using ChatGPT plan') && document.querySelector('#chatgpt-plan-status a').getAttribute('href')==='accordcode://connections/chatgpt/usage'");
await evaluate("document.dispatchEvent(new KeyboardEvent('keydown',{key:',',ctrlKey:true,bubbles:true}))");
await wait("Settings visible","document.querySelector('#settings').open");
await evaluate("document.querySelector('#settings-nav [data-page=connections]').click()");
await wait("Native login link", "document.querySelector('.connection-tools a').textContent==='Continue with ChatGPT' && document.querySelector('.connection-tools a').getAttribute('href')==='accordcode://connections/chatgpt'");
await wait("No User-Agent control on plan accounts", "[...document.querySelectorAll('.connection-card')].filter(e=>e.textContent.includes('ChatGPT plan')).every(e=>!e.querySelector('select'))");
await wait("Signed-out registration has only reauthorization, no activation", "(()=>{const row=[...document.querySelectorAll('.connection-card')].find(e=>e.textContent.includes('Signed out'));return row && row.querySelector('a[href$=ccccc'+ 'c'.repeat(27)+']') && !row.querySelector('button')})()");
await evaluate("document.querySelector('#settings-close').click()");
await evaluate("fetch('/fixture/signout-beta',{method:'POST'}).then(()=>window.dispatchEvent(new Event('accordcode:connections-changed')))");
await wait("No automatic fallback if selected account signs out","document.querySelector('#model-select').value==='' && document.querySelector('#model-select').selectedOptions[0].textContent==='Choose an account and model'");
await evaluate("window.dispatchEvent(new Event('accordcode:connections-changed'))");
await sleep(600);
await wait("Still no fallback after refresh","document.querySelector('#model-select').value===''");
if (errors.length) throw new Error(errors.join("; "));
ws.close();
