const assert = require("node:assert/strict");
const html = require("node:fs").readFileSync(__dirname + "/index.html", "utf8");
assert.doesNotMatch(html, /council/i);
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
// Code remains literal, including markup-looking text, and ordinary text
// must never collide with internal renderer markers.
assert.equal(renderMarkdown('Use `a * b * c` and `[label](https://example.com)`.'),
  '<p>Use <code>a * b * c</code> and <code>[label](https://example.com)</code>.</p>');
assert.equal(renderMarkdown('@@CODEBLOCK0@@'), '<p>@@CODEBLOCK0@@</p>');
const marker = renderMarkdown('@@CODEBLOCK0@@\n```text\nhello\n```');
assert.match(marker, /<p>@@CODEBLOCK0@@<\/p>/);
assert.equal((marker.match(/class="code-block"/g)||[]).length,1);
assert.match(renderMarkdown('````text\n```\ninside\n```\n````'), /<code>```\ninside\n```<\/code>/);
assert.match(renderMarkdown('```python\nprint("partial")'), /class="code-block"/);
assert.equal(renderMarkdown('[**example**](https://example.com/a?x=1&y=2)'),
  '<p><a href="https://example.com/a?x=1&amp;y=2" target="_blank" rel="noopener noreferrer"><strong>example</strong></a></p>');
assert.match(renderMarkdown('`<img src=x onerror=alert(1)>`'), /&lt;img/);

const coloredDiff=renderDiff('--- a/example.py\n+++ b/example.py\n@@ -1 +1 @@\n-def old():\n+def new():');
assert.match(coloredDiff,/diff-hunk/); assert.match(coloredDiff,/diff-line add/); assert.match(coloredDiff,/syn-keyword">def/);
assert.match(renderToolDescription('Proposed change\n--- a/example.py\n+++ b/example.py\n+print("hi")'),/diff-line add/);
assert.match(renderToolInput({name:'write_file',input:{path:'example.py',content:'def f(): pass'}}),/syn-keyword">def/);

const { isReasoningNotice, toolCategory } = require("./app.js");
assert.ok(isReasoningNotice("DeepSeek live reasoning is shown when the exact provider stream is available. Exact in-memory replay is not saved. Older/restarted history uses non-thinking compatibility."));
assert.ok(!isReasoningNotice("DeepSeek provider failed to authenticate."));
assert.equal(toolCategory({name:"bash",input:{command:"ls -la"}}),"command");
assert.equal(toolCategory({name:"read_file",input:{path:"/skills/example/SKILL.md"}}),"skill");
assert.equal(toolCategory({name:"read_file",input:{path:"notes/FakeSKILL.md"}}),"tool");
assert.equal(toolCategory({name:"write_file",input:{path:"SKILL.md"}}),"tool");
assert.equal(toolCategory({name:"ssh_remote",input:{action:"run",host:"vps",command:"uptime"}}),"command");
assert.equal(toolCategory({name:"ssh_remote",input:{action:"list_aliases"}}),"tool");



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

{
  const {renderApprovalContent}=require('./app.js');
  const command="cd /tmp/example && python3 - <<'EOF'\nimport os\nprint('<script>')\nEOF\n";
  const html=renderApprovalContent({name:"bash",input:{command},permission:{description:"Auto mode requires one-time approval.\n"+command}});
  require('node:assert/strict').match(html,/class="code-copy"/);
  require('node:assert/strict').match(html,/<span class="syn-keyword">import<\/span>/);
  require('node:assert/strict').match(html,/&lt;script&gt;/);
  require('node:assert/strict').doesNotMatch(html,/<script>/);
  require('node:assert/strict').match(html,/EOF\n<\/code>/);
}
