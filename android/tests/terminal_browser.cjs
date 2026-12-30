/* Optional Chromium regression: test the exact packaged xterm.js assets with
 * a mock native bridge. Set CHROMIUM_BIN and PLAYWRIGHT_MODULE if nonstandard. */
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||"playwright");
const assert=require("node:assert/strict");
const {pathToFileURL}=require("node:url");
const path=require("node:path");

(async()=>{
  const browser=await chromium.launch({executablePath:process.env.CHROMIUM_BIN||undefined,headless:true,args:["--no-sandbox"]});
  try {
    const page=await browser.newPage({viewport:{width:390,height:760}});
    await page.addInitScript(()=>{
      window.capture={resize:[],input:[]};
      window.NativeTerminal={resize:(r,c)=>capture.resize.push([r,c]),send:s=>capture.input.push(s)};
    });
    const errors=[];
    page.on("pageerror",e=>errors.push(String(e)));
    page.on("console",m=>{if(m.type()==="error")errors.push(m.text());});
    await page.goto(pathToFileURL(path.resolve(__dirname,"../app/src/main/assets/terminal/index.html")).href);
    await page.waitForFunction(()=>window.AccordTerminal&&window.capture.resize.length);
    await page.evaluate(()=>AccordTerminal.start(false));
    const write=async(buf)=>page.evaluate(s=>AccordTerminal.write(s),buf.toString("base64"));
    await write(Buffer.from("\x1b[31mred\x1b[0m\r\n"));
    const bytes=Buffer.from("Ж");await write(bytes.subarray(0,1));await write(bytes.subarray(1));
    await page.waitForTimeout(400);
    const text=await page.locator(".xterm-rows").innerText();
    assert(text.includes("red"));assert(text.includes("Ж"));
    const red=await page.locator(".xterm-rows span").filter({hasText:"red"}).first().evaluate(e=>getComputedStyle(e).color);
    assert.notEqual(red,"rgb(226, 229, 239)");
    await write(Buffer.from("\x1b[?1049h\x1b[HALT SCREEN"));await page.waitForTimeout(200);
    assert((await page.locator(".xterm-rows").innerText()).includes("ALT SCREEN"));
    await write(Buffer.from("\x1b[?1049l"));await page.waitForTimeout(200);
    assert((await page.locator(".xterm-rows").innerText()).includes("red"));
    await page.keyboard.type("z");await page.waitForTimeout(100);
    assert((await page.evaluate(()=>capture.input)).includes("eg=="));
    const previous=(await page.evaluate(()=>capture.resize)).length;
    await page.setViewportSize({width:390,height:410});await page.waitForTimeout(250);
    assert((await page.evaluate(()=>capture.resize)).length>previous);
    await page.evaluate(()=>AccordTerminal.selectOutput());
    assert((await page.evaluate(()=>AccordTerminal.selection())).includes("red"));
    assert.deepEqual(errors,[]);
    if(process.env.SCREENSHOT)await page.screenshot({path:process.env.SCREENSHOT});
    console.log("HARNESS_TERMINAL_BROWSER_OK ANSI, split UTF-8, alternate screen, input, resize, selection, offline CSP");
  } finally {await browser.close();}
})().catch(e=>{console.error(e);process.exit(1);});
