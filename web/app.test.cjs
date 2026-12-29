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
const { handleEvent, updateStats, renderDiff, fitsPrompt } = require("./app.js");

assert.equal(fitsPrompt('я'.repeat(16384)), true);
assert.equal(fitsPrompt('я'.repeat(16384) + 'x'), false);
assert.equal(fitsPrompt('😀'.repeat(8193)), false);

// Replaying the event log must not stop a newer generation.
handleEvent("s", "current", "finished", {prompt_id: "previous"}, new Map(), () => assert.fail("stale finish"));
updateStats({cost: {known: false, total_usd: 0}});
assert.match(elements.get("cost-stat").textContent, /Cost: —/);
assert.match(renderDiff("+<script>"), /&lt;script&gt;/);
