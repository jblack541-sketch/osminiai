// Opens the local dashboard in plain Chrome, opens the Free AI Stack tab, and clicks
// through the "Servers and your computers" panel: setup, make link code, connect, send,
// sync and backup. Plain Chrome is used because the dashboard refuses OSminiAI's own
// browser on purpose (it answers 403 to the OSminiAI-Agent user agent).
//   node scripts/dashboard-panel-check.mjs <dashboard url> <out dir> <node B link code file> <node B url>
// Link codes are never printed or written to the output files.
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const [url, out, codeFile, nodeBUrl] = process.argv.slice(2);
fs.mkdirSync(out, { recursive: true });
const chrome = ["google-chrome", "google-chrome-stable", "chromium"].find(c =>
  (process.env.PATH || "").split(":").some(d => { try { fs.accessSync(path.join(d, c), fs.constants.X_OK); return true; } catch { return false; } }));
if (!chrome) { console.log("[FAIL] no Chrome found for the dashboard panel check"); process.exit(1); }
const port = 9333;
const prof = path.join(out, "chrome-profile-panel");
const proc = spawn(chrome, ["--headless=new", "--no-sandbox", "--disable-gpu", "--hide-scrollbars", `--remote-debugging-port=${port}`, `--user-data-dir=${prof}`, "--window-size=1280,2600", "about:blank"], { stdio: "ignore" });
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
let fail = 0;
const pass = (m) => console.log("[PASS] " + m);
const bad = (m) => { console.log("[FAIL] " + m); fail = 1; };
const results = [];

async function pageWs() {
  for (let i = 0; i < 60; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
      const p = list.find(t => t.type === "page");
      if (p) return p.webSocketDebuggerUrl;
    } catch {}
    await sleep(500);
  }
  throw new Error("Chrome debugging port did not open");
}

let id = 0;
const pending = new Map();
const dialogs = [];
let ws;
function send(method, params = {}) {
  return new Promise((resolve, reject) => {
    const i = ++id;
    pending.set(i, { resolve, reject });
    ws.send(JSON.stringify({ id: i, method, params }));
  });
}
async function evaluate(expr) {
  const r = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error("page error: " + (r.exceptionDetails.exception?.description || r.exceptionDetails.text));
  return r.result.value;
}
async function waitFor(expr, ms = 15000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    try { if (await evaluate(expr)) return true; } catch {}
    await sleep(300);
  }
  return false;
}
async function shot(name) {
  await evaluate(`document.getElementById("servers-card").scrollIntoView({block: "start"})`);
  await sleep(400);
  const r = await send("Page.captureScreenshot", { format: "png" });
  fs.writeFileSync(path.join(out, name), Buffer.from(r.data, "base64"));
}
const text = (eid) => evaluate(`(document.getElementById(${JSON.stringify(eid)}) || {}).textContent || ""`);
function record(step, ok, detail) {
  results.push({ step, ok, detail });
  (ok ? pass : bad)(`dashboard panel: ${step}${detail ? " (" + detail + ")" : ""}`);
}

try {
  const wsUrl = await pageWs();
  ws = new WebSocket(wsUrl);
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
  ws.onmessage = (ev) => {
    const m = JSON.parse(ev.data);
    if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.reject(new Error(m.error.message)) : p.resolve(m.result); }
    if (m.method === "Page.javascriptDialogOpening") {
      dialogs.push(m.params.message);
      send("Page.handleJavaScriptDialog", { accept: true }).catch(() => {});
    }
  };
  await send("Page.enable");
  await send("Runtime.enable");
  await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 2600, deviceScaleFactor: 1, mobile: false });
  await send("Page.navigate", { url });
  const loaded = await waitFor(`!!document.getElementById("servers-card") && document.readyState === "complete"`);
  if (!loaded) throw new Error("dashboard did not load");
  await evaluate(`document.querySelector('[data-panel="free-stack"]').click()`);
  await evaluate(`(() => { const b = document.getElementById("shell-open-servers"); if (b && b.offsetParent !== null) b.click(); })()`);
  const visible = await waitFor(`document.getElementById("servers-card").offsetParent !== null`);
  record("Free AI Stack tab shows the Servers and your computers panel", visible);
  await shot("dashboard-servers.png");

  await evaluate(`document.getElementById("servers-setup").click()`);
  const setupDone = await waitFor(`(() => { const t = document.getElementById("servers-setup-out").textContent || ""; return /systemd|startup|service/i.test(t) && t.split("\\n").length > 4; })()`, 30000);
  const setupText = await text("servers-setup-out");
  record("setup button checks this computer and sets it up", dialogs.length > 0 && setupDone, `confirmation asked: ${dialogs.length > 0}`);
  fs.writeFileSync(path.join(out, "panel-setup.txt"), setupText);

  await evaluate(`document.getElementById("servers-linkcode").click()`);
  const codeShown = await waitFor(`(document.getElementById("servers-setup-out").textContent || "").includes("osmlink1.")`);
  record("make link code button shows this computer's link code", codeShown);
  await evaluate(`document.getElementById("servers-setup-out").textContent = "(link code hidden in this test output)"`);

  const codeB = fs.readFileSync(codeFile, "utf8").trim();
  await evaluate(`(() => { document.getElementById("servers-add-name").value = "node-b";
    document.getElementById("servers-add-code").value = ${JSON.stringify(codeB)};
    document.getElementById("servers-add-url").value = ${JSON.stringify(nodeBUrl)};
    document.getElementById("servers-add").click(); })()`);
  const connected = await waitFor(`(document.getElementById("servers-list").textContent || "").includes("node-b")`, 20000);
  record("connect button adds node B", connected, connected ? "" : (await text("servers-out")).slice(0, 200));

  const runOp = async (op, from, to) => {
    await evaluate(`(() => { document.getElementById("servers-out").textContent = "";
      document.getElementById("servers-peer").value = "node-b";
      document.getElementById("servers-op").value = ${JSON.stringify(op)};
      document.getElementById("servers-from").value = ${JSON.stringify(from)};
      document.getElementById("servers-to").value = ${JSON.stringify(to)};
      document.getElementById("servers-go").click(); })()`);
    await waitFor(`(() => { const t = document.getElementById("servers-out").textContent || ""; return t && t !== "Working..."; })()`, 60000);
    return text("servers-out");
  };
  const plainResult = (text, pattern) => pattern.test(text) && !/"(?:ok|verified|files|changes)"\s*:/.test(text);
  let t = await runOp("send", "agents/panel-demo", "received/panel-demo");
  fs.writeFileSync(path.join(out, "panel-send.txt"), t);
  record("send through the panel", plainResult(t, /^Sent [1-9]\d* file\(s\) \([\d.]+ [KMGT]?B\) to node-b\. Every file checked with SHA-256\.$/), t);
  t = await runOp("backup", "", "");
  fs.writeFileSync(path.join(out, "panel-backup.txt"), t);
  record("backup through the panel", plainResult(t, /^Backup from node-b saved: \d+ file\(s\) \([\d.]+ [KMGT]?B\)\. Every file checked with SHA-256\.$/), t);

  await evaluate(`(() => { document.getElementById("servers-out").textContent = "";
    document.getElementById("servers-peer").value = "node-b";
    document.getElementById("servers-sync-local").value = "agents/panel-demo";
    document.getElementById("servers-sync-remote").value = "received/panel-demo";
    document.getElementById("servers-sync").click(); })()`);
  await waitFor(`(() => { const t = document.getElementById("servers-out").textContent || ""; return t && t !== "Syncing..."; })()`, 60000);
  t = await text("servers-out");
  fs.writeFileSync(path.join(out, "panel-sync.txt"), t);
  record("sync through the panel", plainResult(t, /^Sync with node-b finished: \d+ sent, \d+ pulled, \d+ unchanged(?:, \d+ conflict\(s\) kept)?\.$/), t);
  await evaluate('document.getElementById("servers-allow-render").click()');
  const renderOn = await waitFor('(document.getElementById("servers-allow-render-state").textContent || "").includes("on")');
  record("allow-render button turns remote rendering on", renderOn, await text("servers-allow-render-state"));
  await evaluate('document.getElementById("servers-allow-render").click()');
  const renderOff = await waitFor('(document.getElementById("servers-allow-render-state").textContent || "").includes("off")');
  record("allow-render button turns remote rendering off", renderOff, await text("servers-allow-render-state"));
  await shot("dashboard-servers-after-clicks.png");
} catch (e) {
  bad("dashboard panel check error: " + e.message);
} finally {
  fs.writeFileSync(path.join(out, "panel-results.json"), JSON.stringify(results, null, 1));
  try { ws && ws.close(); } catch {}
  proc.kill("SIGKILL");
}
process.exit(fail);
