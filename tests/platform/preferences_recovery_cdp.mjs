const [base,token,port,workspace]=process.argv.slice(2);
const sleep=ms=>new Promise(r=>setTimeout(r,ms));
let target;
for(let i=0;i<100&&!target;i++){
  try{target=(await(await fetch('http://127.0.0.1:'+port+'/json/list')).json()).find(x=>x.type==='page')}catch{}
  if(!target)await sleep(100);
}
if(!target)throw Error('No Chromium page');
const ws=new WebSocket(target.webSocketDebuggerUrl);
await new Promise((ok,bad)=>{ws.addEventListener('open',ok,{once:true});ws.addEventListener('error',bad,{once:true})});
let id=0; const pending=new Map();
ws.addEventListener('message',e=>{const m=JSON.parse(e.data);if(pending.has(m.id)){const [ok,bad]=pending.get(m.id);pending.delete(m.id);m.error?bad(Error(m.error.message)):ok(m.result)}});
const send=(method,params={})=>new Promise((ok,bad)=>{pending.set(++id,[ok,bad]);ws.send(JSON.stringify({id,method,params}))});
const ev=async expression=>{const r=await send('Runtime.evaluate',{expression,returnByValue:true,awaitPromise:true});if(r.exceptionDetails)throw Error(r.exceptionDetails.text);return r.result.value};
async function wait(expr){for(let i=0;i<100;i++){if(await ev(expr))return;await sleep(100)}throw Error('Timeout: '+expr+' / '+await ev('document.body.innerText.slice(0,800)'))}
try{
 await send('Page.enable');
 await send('Page.navigate',{url:base+'/#token='+token+'&desktop=1&workspace='+encodeURIComponent(workspace)});
 await wait("document.querySelector('#profile')?.classList.contains('direct-settings')");
 await wait("document.documentElement.dataset.toolScope==='restricted'");
 await ev("document.querySelector('#mode-open').click()");
 await wait("document.querySelector('#mode-menu [data-mode-value=auto]')?.textContent==='Auto' && !document.querySelector('#mode-menu [data-mode-value=native-full-auto]')");
 await ev("document.querySelector('#mode-open').click()");

 await ev("document.querySelector('#profile').click()");
 await wait("document.querySelector('#settings').open && document.querySelector('#settings-nav [data-page=appearance]')");
 await wait("document.querySelector('#save-status').textContent.includes('Recovered compatible settings')");
 await ev("document.querySelector('#settings-nav [data-page=appearance]').click()");
 await wait("document.querySelector('[name=theme]')?.value==='oled' && document.querySelector('[name=font_size]')?.value==='17'");
 await ev("const field=document.querySelector('[name=theme]');field.value='glass';field.dispatchEvent(new Event('change'));document.querySelector('#settings-save').click()");
 await wait("!document.querySelector('#settings').open && document.documentElement.dataset.theme==='glass'");
 await ev("document.querySelector('#profile').click()");
 await wait("document.querySelector('#settings').open && document.querySelector('#settings-nav [data-page=appearance]')");
 await ev("document.querySelector('#settings-nav [data-page=appearance]').click()");
 await wait("document.querySelector('[name=theme]')?.value==='glass'");
 console.log('PASS: actual Desktop Settings opens, retains OLED and font size, saves glass and reopens');
}finally{ws.close()}
