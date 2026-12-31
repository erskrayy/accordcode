"use strict";
(() => {
  // This local, bundled terminal has no network or navigation. Its bridge sends
  // only terminal input bytes and dimensions; output is rendered as terminal data.
  const send = data => {
    for (let pos=0; pos<data.length; pos+=8192) {
      let raw="";
      for (const b of data.subarray(pos,pos+8192)) raw+=String.fromCharCode(b);
      NativeTerminal.send(btoa(raw));
    }
  };
  const common = {cursorBlink:true,convertEol:false,scrollback:1000,fontFamily:"monospace",fontSize:14,lineHeight:1.16,allowProposedApi:false};
  const dark = {background:"#111315",foreground:"#e4e8ec",cursor:"#9bcbff",selectionBackground:"#25384b"};
  const light = {background:"#f6f8fa",foreground:"#17212b",cursor:"#265e90",selectionBackground:"#dce8f5",black:"#252836",white:"#5f687a",brightBlack:"#656d7b",brightWhite:"#15171d"};
  const term = new Terminal({...common,theme:dark});
  const fit = new FitAddon.FitAddon();
  term.loadAddon(fit);
  term.open(document.getElementById("terminal"));
  term.onData(value=>send(new TextEncoder().encode(value)));
  term.onBinary(value=>send(Uint8Array.from(value,c=>c.charCodeAt(0)&255)));
  let last="",scheduled=false;
  const resize = () => {
    if(scheduled)return;
    scheduled=true;
    requestAnimationFrame(()=>{
      scheduled=false;
      try {fit.fit(); const key=term.rows+":"+term.cols;if(key!==last&&term.rows>=2&&term.cols>=2){last=key;NativeTerminal.resize(term.rows,term.cols);}}catch(_){}
    });
  };
  new ResizeObserver(resize).observe(document.getElementById("terminal"));
  window.AccordTerminal={
    start(isLight){term.options.theme=isLight?light:dark;document.body.style.background=isLight?"#f6f8fa":"#111315";resize();term.focus();},
    write(base64){const input=atob(base64);term.write(Uint8Array.from(input,c=>c.charCodeAt(0)));},
    focus(){term.focus();},
    selectOutput(){term.selectAll();},
    selection(){return term.getSelection();}
  };
  document.addEventListener("click",e=>{if(e.target.closest("a"))e.preventDefault();},true);
  resize();
})();
