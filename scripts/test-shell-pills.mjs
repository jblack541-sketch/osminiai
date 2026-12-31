// Run from the repository root with node scripts/test-shell-pills.mjs
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";

const source = readFileSync("src/ui_shell.js", "utf8");
const start = source.indexOf("var topbarRight =");
const end = source.indexOf("function syncUpdatePillVisibility", start);
assert.ok(start >= 0 && end > start, "Could not find top bar setup");

const version = new EventTarget();
const update = new EventTarget();
const popover = { hidden: true, style: {}, focus() {} };
const connected = new Map([
  ["live", {}], ["version-pill", version], ["update-pill", update],
  ["updates-popover", popover],
]);
for (const button of [version, update]) {
  button.setAttribute = (name, value) => { button[name] = value; };
}

// A moved node is invisible to document.getElementById until the bar mounts.
const context = {
  document: new EventTarget(),
  $: id => connected.get(id) ?? null,
  el: () => ({
    appendChild(child) {
      for (const [id, node] of connected) if (node === child) connected.delete(id);
    },
    getBoundingClientRect: () => ({ bottom: 40 }),
  }),
  wsWrap: {}, detailsToggleBtn: {}, mobileMenuBtn: {},
  topbarAvatar: {}, topbarTitle: {}, topbarSub: {},
};
runInNewContext(source.slice(start, end), context);
assert.equal(context.updatePillEl, update);
for (const button of [version, update]) {
  button.dispatchEvent(new Event("click"));
  assert.equal(popover.hidden, false);
  assert.equal(button["aria-expanded"], "true");
  button.dispatchEvent(new Event("click"));
  assert.equal(popover.hidden, true);
}
