require("node:child_process").execFileSync(process.execPath, ["--check", require("node:path").join(__dirname, "../tests/platform/council_ui_cdp.mjs")]);
const assert = require("node:assert/strict");
const html = require("node:fs").readFileSync(__dirname + "/index.html", "utf8");
const elements = new Map([...html.matchAll(/id="([^"]+)"/g)].map(([,id]) => [id, { addEventListener() {} }]));
global.document = {
  addEventListener() {},
  getElementById(id) {
    assert.ok(elements.has(id), "Unknown element " + id);
    return elements.get(id);
  },
};
global.sessionStorage = { getItem() {} };
global.location = { hash: "" };
const { handleEvent, updateStats, renderDiff, renderMarkdown, highlightCode, renderToolDescription, renderToolInput, fitsPrompt } = require("./app.js");

assert.equal(fitsPrompt('я'.repeat(16384)), true);
assert.equal(fitsPrompt('я'.repeat(16384) + 'x'), false);
assert.equal(fitsPrompt('😀'.repeat(8193)), false);

// Replaying the event log must not stop a newer generation.
handleEvent("s", "current", "finished", {prompt_id: "previous"}, new Map(), () => assert.fail("stale finish"));
updateStats({cost: {known: false, total_usd: 0}});
assert.match(elements.get("cost-stat").textContent, /Cost: —/);
assert.match(renderDiff("+<script>"), /&lt;script&gt;/);
const python = highlightCode('def main():\n    # comment\n    print("hello")', 'python');
assert.match(python, /syn-keyword">def/);
assert.match(python, /syn-comment"># comment/);
assert.match(python, /syn-string">&quot;hello&quot;/);
assert.match(highlightCode('{"foo":42}', 'json'), /syn-property">&quot;foo&quot;/);
assert.match(highlightCode('<script>alert(1)</script>', 'unknown'), /&lt;script&gt;/);
assert.match(renderMarkdown('```python\ndef main():\n    pass\n```'), /syn-keyword">def/);
const coloredDiff=renderDiff('--- a/example.py\n+++ b/example.py\n@@ -1 +1 @@\n-def old():\n+def new():');
assert.match(coloredDiff,/diff-hunk/); assert.match(coloredDiff,/diff-line add/); assert.match(coloredDiff,/syn-keyword">def/);
assert.match(renderToolDescription('Proposed change\n--- a/example.py\n+++ b/example.py\n+print("hi")'),/diff-line add/);
assert.match(renderToolInput({name:'write_file',input:{path:'example.py',content:'def f(): pass'}}),/syn-keyword">def/);


// Decode UTF-8 split in the middle of a character and never advance the cursor
// past a torn SSE frame (a reconnect must ask for that event again).
(async () => {
  const {parseSseStream} = require("./app.js");
  const wire = new TextEncoder().encode(': keep-alive\nid: 12\nevent: notice\ndata: {"text":"привет"}\n\nid: 13\nevent: finished\ndata: {"type":"finished"}\n');
  const body = new ReadableStream({start(c) { for (const b of wire) c.enqueue(Uint8Array.of(b)); c.close(); }});
  const output = [];
  await parseSseStream({body}, "fixture", (id, event, data) => output.push({id,event,data}));
  assert.deepEqual(output, [{id:12, event:"notice", data:{text:"привет"}}]);
})().catch(error => { console.error(error); process.exitCode = 1; });
