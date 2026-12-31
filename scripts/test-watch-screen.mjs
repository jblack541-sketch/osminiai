#!/usr/bin/env node
// Watch screen live browser test: real OSminiAI backend, mocked AI model, real OSminiBrowser.
// Usage: node scripts/test-watch-screen.mjs <path-to-osminiai-bin> <output-dir> [osminibrowser-dir]
import { spawn } from "node:child_process";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";

const [BIN, OUT_DIR, BROWSER_DIR] = process.argv.slice(2);
if (!BIN || !OUT_DIR) {
  console.error("Usage: node scripts/test-watch-screen.mjs <osminiai-bin> <out-dir> [osminibrowser-dir]");
  process.exit(2);
}
const HOME_DIR = path.join(OUT_DIR, "watch-home");
const PROF_DIR = path.join(OUT_DIR, "watch-chrome-profile");
const UI_PORT = Number(process.env.WATCH_UI_PORT || 18962);
const CDP_PORT = Number(process.env.WATCH_CDP_PORT || 9352);
const MOCK_PORT = Number(process.env.WATCH_MOCK_PORT || 18963);
fs.rmSync(HOME_DIR, { recursive: true, force: true });
fs.rmSync(PROF_DIR, { recursive: true, force: true });
fs.mkdirSync(HOME_DIR, { recursive: true });
fs.mkdirSync(OUT_DIR, { recursive: true });

const sleep = ms => new Promise(r => setTimeout(r, ms));
let fail = 0;
const results = [];
const pass = m => { console.log("[PASS]", m); results.push({ ok: true, m }); };
const bad = m => { console.log("[FAIL]", m); results.push({ ok: false, m }); fail = 1; };
const check = (cond, m) => cond ? pass(m) : bad(m);

// ---------- Mock AI model (OpenAI-style chat completions) + a small web page ----------
const toolCall = (name, args) => ({ id: "call-" + Math.random().toString(36).slice(2), type: "function", function: { name, arguments: JSON.stringify(args) } });
const reply = content => ({ choices: [{ message: { role: "assistant", content }, finish_reason: "stop" }] });
const calls = (...c) => ({ choices: [{ message: { role: "assistant", content: "", tool_calls: c }, finish_reason: "tool_calls" }] });
const slowGate = { release: null };
const mock = http.createServer((req, res) => {
  let body = "";
  req.on("data", c => body += c);
  req.on("end", async () => {
    if (req.method === "GET" && req.url.startsWith("/page")) {
      res.writeHead(200, { "content-type": "text/html" });
      res.end("<!doctype html><html><head><title>Example Domain</title><style>body{font-family:sans-serif;background:#f4f7ff;padding:60px}h1{font-size:56px;color:#234}p{font-size:26px}</style></head><body><h1>Example Domain</h1><p>This page is used to test the Watch screen.</p><p><a href='#'>More information...</a></p></body></html>");
      return;
    }
    if (!req.url.includes("/chat/completions")) { res.writeHead(200, { "content-type": "application/json" }); res.end(JSON.stringify({ data: [{ id: "mock" }] })); return; }
    const j = JSON.parse(body || "{}");
    const msgs = j.messages || [];
    const lastUser = [...msgs].reverse().find(m => m.role === "user");
    const text = String(lastUser?.content || "");
    const toolResults = msgs.filter(m => m.role === "tool").length;
    // Count tool results since the last user message
    let since = 0;
    for (let i = msgs.length - 1; i >= 0; i--) { if (msgs[i].role === "user") break; if (msgs[i].role === "tool") since++; }
    let out;
    if (/browse/i.test(text)) {
      if (since === 0) out = calls(toolCall("adapter_run", { tool: "headless_browser_page_map", params: { url: "http://127.0.0.1:" + MOCK_PORT + "/page", tab: "watch-demo" } }));
      else if (since === 1) { await sleep(30000); out = calls(toolCall("vfs_write", { path: "page-notes.md", content: "Example Domain page notes" })); }
      else out = reply("I opened the page and saved page-notes.md.");
    } else if (/report/i.test(text)) {
      if (since === 0) out = calls(toolCall("vfs_write", { path: "report.md", content: "# Report\nAll good." }));
      else if (since === 1) { await sleep(12000); out = calls(toolCall("vfs_read", { path: "report.md" })); }
      else out = reply("Done. report.md is saved.");
    } else if (/slow/i.test(text)) {
      await new Promise(r => { slowGate.release = r; setTimeout(r, 60000); });
      out = reply("Slow answer.");
    } else if (/todo/i.test(text)) {
      if (since === 0) out = calls(toolCall("vfs_write", { path: "todo.md", content: "- item" }));
      else out = reply("Saved todo.md.");
    } else {
      out = reply("Hello from the mock model.");
    }
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify(out));
  });
});
await new Promise(r => mock.listen(MOCK_PORT, "127.0.0.1", r));

// ---------- Real OSminiAI ----------
const env = { ...process.env, OSMINIAI_NO_OPEN: "1" };
if (BROWSER_DIR) env.OSMINIBROWSER_RUNTIME_DIR = BROWSER_DIR;
const app = spawn(BIN, ["serve", "--home", HOME_DIR, "--bind", "127.0.0.1:" + UI_PORT, "--no-mini"], { stdio: ["ignore", "pipe", "pipe"], env });
let appErr = "";
app.stderr.on("data", d => appErr += d.toString());
const base = "http://127.0.0.1:" + UI_PORT;
let ready = false;
for (let i = 0; i < 80; i++) { try { const r = await fetch(base + "/ui"); if (r.ok) { ready = true; break; } } catch {} await sleep(250); }
if (!ready) { console.error("OSminiAI failed to start", appErr.slice(-800)); process.exit(1); }
pass("Real OSminiAI backend running on :" + UI_PORT);
const api = async (p, method = "GET", body) => {
  const r = await fetch(base + p, { method, headers: { "content-type": "application/json", origin: base }, body: body ? JSON.stringify(body) : undefined });
  const t = await r.text(); let d = {}; try { d = t ? JSON.parse(t) : {}; } catch { d = { raw: t }; }
  return { status: r.status, data: d };
};
await api("/api/agents");
const mk = async (name, tool_mode) => (await api("/api/agents", "POST", { name, model: "mock-model", base_url: "http://127.0.0.1:" + MOCK_PORT + "/v1", tool_mode, system_prompt: "Help.", read_workspace_chat: false, read_workspace_files: true })).data;
const writer = await mk("Report Writer", "auto");
const browser = await mk("Web Researcher", "auto");
const asker = await mk("Careful Helper", "ask");
const slow = await mk("Slow Thinker", "auto");
check(writer.id && browser.id && asker.id && slow.id, "Created four test agents pointed at the mock model");
await api("/v1/vfs/file", "POST", { session: "default", path: "notes.txt", content: "hello" });
await api("/api/team/message", "POST", { bot: "Design Bot", text: "placeholder" }).catch(() => {});

// ---------- Headless Chrome ----------
const chromeBin = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"].find(c => (process.env.PATH || "").split(":").some(d => { try { fs.accessSync(path.join(d, c), fs.constants.X_OK); return true; } catch { return false; } }));
const ch = spawn(chromeBin, ["--headless=new", "--no-sandbox", "--disable-gpu", "--hide-scrollbars", "--window-size=1440,900", "--user-data-dir=" + PROF_DIR, "--remote-debugging-port=" + CDP_PORT, "about:blank"], { stdio: "ignore" });
let targets;
for (let i = 0; i < 60; i++) { try { targets = await (await fetch("http://127.0.0.1:" + CDP_PORT + "/json")).json(); if (targets.some(t => t.type === "page")) break; } catch {} await sleep(250); }
const page = targets.find(t => t.type === "page");
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise(r => ws.onopen = r);
let cid = 0; const pending = new Map(); const consoleErrors = [];
ws.onmessage = e => {
  const m = JSON.parse(e.data);
  if (m.id && pending.has(m.id)) { pending.get(m.id)(m); pending.delete(m.id); }
  if (m.method === "Runtime.exceptionThrown") consoleErrors.push("EXCEPTION: " + (m.params.exceptionDetails?.exception?.description || m.params.exceptionDetails?.text));
};
const send = (method, params = {}) => new Promise(r => { const id = ++cid; pending.set(id, r); ws.send(JSON.stringify({ id, method, params })); });
const ev = async expr => { const r = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true }); if (r.result?.exceptionDetails) throw new Error(r.result.exceptionDetails.exception?.description || r.result.exceptionDetails.text); return r.result?.result?.value; };
const shot = async name => { await sleep(400); const r = await send("Page.captureScreenshot", { format: "png" }); fs.writeFileSync(path.join(OUT_DIR, name), Buffer.from(r.result.data, "base64")); console.log("[SHOT]", name); };
const clickSel = async sel => ev("(() => { const e = document.querySelector(" + JSON.stringify(sel) + "); if (!e) return false; e.click(); return true; })()");
const waitFor = async (expr, ms = 15000) => { const end = Date.now() + ms; while (Date.now() < end) { try { if (await ev(expr)) return true; } catch {} await sleep(250); } return false; };
await send("Page.enable"); await send("Runtime.enable");
await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
await send("Page.navigate", { url: base + "/ui" });
check(await waitFor("!!document.getElementById('watch-nav')", 20000), "Watch button appears in the main sidebar");
await shot("01-sidebar-watch-button.png");

// Start agents through the real chat API
const chat = (id, message) => api("/api/agents/" + id + "/chat", "POST", { message });
const pWriter = chat(writer.id, "Write a short report");
await sleep(300);
const pBrowser = chat(browser.id, "Browse the example page and take notes");
const pAsker = chat(asker.id, "Save a todo list");
await sleep(1500);

await clickSel("#watch-nav");
check(await waitFor("!document.getElementById('watch-view').hidden"), "Clicking Watch opens the Watch screen");
await sleep(2000);
const cards = await ev("[...document.querySelectorAll('[data-watch-card]')].map(c => ({id: c.getAttribute('data-watch-card'), status: c.querySelector('.watch-status').textContent, task: c.querySelector('.watch-task').textContent, steps: [...c.querySelectorAll('.watch-steps li')].map(l => l.textContent), approvals: [...c.querySelectorAll('.watch-approval-text')].map(a => a.textContent)}))");
console.log(JSON.stringify(cards, null, 1));
const byName = async name => (await ev("[...document.querySelectorAll('[data-watch-card]')].map(c => ({name: c.querySelector('.watch-name').textContent, status: c.querySelector('.watch-status').textContent, task: c.querySelector('.watch-task').textContent, steps: [...c.querySelectorAll('.watch-steps li')].map(l => l.textContent), approvals: [...c.querySelectorAll('.watch-approval-text')].map(a => a.textContent), buttons: [...c.querySelectorAll('.watch-approval button')].map(b => b.textContent), img: !!c.querySelector('.watch-screen img:not([hidden])')}))")).find(c => c.name === name);
const w1 = await byName("Report Writer");
check(w1 && w1.status === "Working", "Report Writer shows Working while it runs");
check(w1 && w1.steps.some(s => s === "Wrote report.md"), "Steps stream in plain words (Wrote report.md)");
const a1 = await byName("Careful Helper");
check(a1 && a1.status === "Waiting on you" && a1.approvals.some(t => /Wants to write todo\.md/.test(t)) && a1.buttons.includes("Allow") && a1.buttons.includes("Deny"), "Careful Helper shows Waiting on you with Allow/Deny inline");
await shot("02-watch-grid-working-and-waiting.png");

// Browser thumbnail
const gotThumb = await waitFor("(() => { const c = [...document.querySelectorAll('[data-watch-card]')].find(c => c.querySelector('.watch-name').textContent === 'Web Researcher'); const i = c && c.querySelector('.watch-screen img'); return !!(i && !i.hidden && i.naturalWidth > 0); })()", 25000);
check(gotThumb, "Web Researcher card shows a live browser thumbnail");
const b1 = await byName("Web Researcher");
check(b1 && b1.steps.some(s => /^Opened 127\.0\.0\.1/.test(s) || /^Opened /.test(s)), "Browser step reads as 'Opened …' (" + (b1 ? b1.steps.join(" | ") : "") + ")");
await shot("03-watch-grid-browser-thumbnail.png");

// Allow inline
await ev("(() => { const c = [...document.querySelectorAll('[data-watch-card]')].find(c => c.querySelector('.watch-name').textContent === 'Careful Helper'); [...c.querySelectorAll('.watch-approval button')].find(b => b.textContent === 'Allow').click(); })()");
await pAsker;
await sleep(1500);
const a2 = await byName("Careful Helper");
check(a2 && a2.status !== "Waiting on you" && a2.steps.some(s => s === "Wrote todo.md"), "Allow on the card lets the waiting action run (Wrote todo.md)");
await shot("04-after-inline-allow.png");

// Expand browser agent
await ev("(() => { [...document.querySelectorAll('[data-watch-card]')].find(c => c.querySelector('.watch-name').textContent === 'Web Researcher').click(); })()");
check(await waitFor("!document.getElementById('watch-detail').hidden"), "Clicking a card opens the bigger view");
await sleep(1500);
const detail = await ev("({title: document.querySelector('#watch-detail h2')?.textContent, buttons: [...document.querySelectorAll('#watch-detail .watch-detail-actions button')].map(b => b.textContent), steps: [...document.querySelectorAll('#watch-detail .watch-steps li')].map(l => l.textContent), big: !!document.querySelector('#watch-detail .watch-screen.big')})");
check(detail.title === "Web Researcher" && detail.big && detail.buttons.includes("Open chat") && detail.buttons.includes("Stop"), "Bigger view has live view, Open chat and Stop: " + JSON.stringify(detail));
await shot("05-expanded-browser-agent.png");

// Stop with confirm
await ev("[...document.querySelectorAll('#watch-detail .watch-detail-actions button')].find(b => b.textContent === 'Stop').click()");
await sleep(500);
check(await ev("[...document.querySelectorAll('#watch-detail button')].some(b => b.textContent === 'Yes, stop')"), "Stop asks for confirmation first");
await shot("06-stop-confirm.png");
await ev("[...document.querySelectorAll('#watch-detail button')].find(b => b.textContent === 'Yes, stop').click()");
await pBrowser;
const stoppedReply = await api("/api/agents/" + browser.id + "/messages");
const lastMsg = (stoppedReply.data || []).slice(-1)[0] || {};
check(lastMsg.content === "Stopped.", "Confirmed Stop ends the agent's turn (reply: " + JSON.stringify(lastMsg.content) + ")");
await sleep(1500);
await shot("07-after-stop.png");
await ev("[...document.querySelectorAll('#watch-detail button')].find(b => b.textContent.includes('All agents')).click()");
await pWriter;
await sleep(1500);
const w2 = await byName("Report Writer");
check(w2 && w2.status === "Idle", "Report Writer shows Idle after finishing");
await shot("08-watch-grid-after-finish.png");

// Slow agent error? Trigger an error by pointing an agent at a closed port
const broken = await mk("Broken Setup", "auto");
await api("/api/agents/" + broken.id, "PUT", { ...broken, base_url: "http://127.0.0.1:9/v1" });
await chat(broken.id, "hello");
await sleep(2000);
const br = await byName("Broken Setup");
check(br && br.status === "Problem", "An agent whose AI can't be reached shows Problem (" + (br && br.status) + ")");
await shot("09-problem-status.png");

// Details
await clickSel("#watch-details-toggle");
await sleep(1200);
check(await ev("!document.getElementById('watch-details').hidden && document.querySelectorAll('#watch-raw-feed .watch-raw-row').length > 0"), "Details shows the raw activity log");
await shot("10-details-raw-log.png");
await clickSel("#watch-details-toggle");

// Old Live activity entry opens Watch details
await clickSel('[data-shell-nav="settings"]');
await sleep(800);
check(await ev("document.getElementById('watch-view').hidden"), "Choosing Settings leaves Watch");
await clickSel('[data-sub-panel="activity"]');
await sleep(1200);
check(await ev("!document.getElementById('watch-view').hidden && !document.getElementById('watch-details').hidden"), "The old Activity entry opens Watch with Details");
await shot("11-old-activity-opens-watch-details.png");

// Open chat from expanded card
await ev("(() => { [...document.querySelectorAll('[data-watch-card]')].find(c => c.querySelector('.watch-name').textContent === 'Report Writer').click(); })()");
await sleep(800);
await ev("[...document.querySelectorAll('#watch-detail button')].find(b => b.textContent === 'Open chat').click()");
await sleep(1200);
check(await ev("document.getElementById('watch-view').hidden && !!document.querySelector('#bot-chat.active, #bot-chat:not([hidden])')"), "Open chat leaves Watch and shows the agent's chat");
await shot("12-open-chat.png");

// Narrow window
await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 720, deviceScaleFactor: 1, mobile: false });
await send("Page.navigate", { url: "about:blank" });
await sleep(500);
await send("Page.navigate", { url: base + "/ui#watch" });
await sleep(3000);
check(await ev("!document.getElementById('watch-view').hidden"), "#watch link opens Watch directly");
await shot("13-watch-1280x720.png");

check(consoleErrors.length === 0, "No browser console errors" + (consoleErrors.length ? ": " + consoleErrors.join(" | ") : ""));
fs.writeFileSync(path.join(OUT_DIR, "watch-test-results.json"), JSON.stringify(results, null, 2));
try { ws.close(); } catch {}
ch.kill(); app.kill(); mock.close(); if (slowGate.release) slowGate.release();
await sleep(500);
console.log(fail ? "WATCH TEST FAILED" : "WATCH TEST PASSED");
process.exit(fail);
