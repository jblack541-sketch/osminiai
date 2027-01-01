#!/usr/bin/env node
// Comprehensive live browser verification for the OSminiAI Stage 1 UI redesign.
// Usage: node scripts/test-ui-redesign.mjs <path-to-osminiai-bin> <output-dir>
// Requires Node 22+ and Chrome/Chromium on PATH or CHROME_BIN pointing to headless_shell.
import { spawn, spawnSync } from "node:child_process";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";

const [BIN, OUT_DIR] = process.argv.slice(2);
if (!BIN || !OUT_DIR) {
  console.error("Usage: node scripts/test-ui-redesign.mjs <osminiai-bin> <out-dir>");
  process.exit(2);
}

const HOME_DIR = path.join(OUT_DIR, "test-home");
const STACK_DIR = path.join(OUT_DIR, "fake-free-stack");
const PROF_DIR = path.join(OUT_DIR, "chrome-profile");
const UI_PORT = 18930;
const CDP_PORT = 9348;

fs.rmSync(HOME_DIR, { recursive: true, force: true });
fs.rmSync(STACK_DIR, { recursive: true, force: true });
fs.rmSync(PROF_DIR, { recursive: true, force: true });
fs.mkdirSync(HOME_DIR, { recursive: true });
fs.mkdirSync(path.join(STACK_DIR, ".venv", "bin"), { recursive: true });
fs.mkdirSync(path.join(STACK_DIR, "router"), { recursive: true });
fs.mkdirSync(OUT_DIR, { recursive: true });

// Create a discovered free-ai-stack dir with 3 of 4 keys saved + valid router config
fs.writeFileSync(path.join(STACK_DIR, ".env"), [
  "LITELLM_MASTER_KEY=test-master-key",
  "GEMINI_API_KEY=test-gemini-key",
  "GROQ_API_KEY=test-groq-key",
  "NVIDIA_NIM_API_KEY=test-nim-key",
].join("\n") + "\n");
fs.writeFileSync(path.join(STACK_DIR, ".venv", "bin", "python"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
fs.writeFileSync(path.join(STACK_DIR, "start-router.sh"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
fs.writeFileSync(path.join(STACK_DIR, "router", "litellm_config.yaml"), [
  "model_list:",
  "  - model_name: reasoning",
  "    litellm_params:",
  "      model: gemini/gemini-4-hydrogen",
  "      api_key: os.environ/GEMINI_API_KEY",
  "  - model_name: fast",
  "    litellm_params:",
  "      model: groq/openai/gpt-oss-20b",
  "      api_key: os.environ/GROQ_API_KEY",
].join("\n") + "\n");

const sleep = ms => new Promise(r => setTimeout(r, ms));
let fail = 0;
const pass = m => console.log("[PASS]", m);
const bad = m => { console.log("[FAIL]", m); fail = 1; };

// 1. Mock Ollama on 127.0.0.1:11434 + Mock Router on 127.0.0.1:4000
let autoRouteHits = 0;
let mediaRequested = false;
const mockOllama = http.createServer((req, res) => {
  let body = "";
  req.on("data", c => body += c);
  req.on("end", () => {
    res.writeHead(200, { "Content-Type": "application/json" });
    if (req.url && req.url.includes("/api/tags")) {
      res.end(JSON.stringify({ models: [{ name: "ornith-1.5:9b", size: 1048576 }, { name: "qwen3.5:2b", size: 1048576 }] }));
    } else if (req.url && req.url.includes("/api/chat")) {
      autoRouteHits++;
      if (!mediaRequested && body.includes("cobalt blue ceramic vase")) {
        mediaRequested = true;
        res.end(JSON.stringify({message:{role:"assistant", content:"", tool_calls:[
          {id:"image-1",function:{name:"media_generate",arguments:{category:"image",prompt:"a cobalt blue ceramic vase"}}}
        ]}, done:true}));
        return;
      }
      res.end(JSON.stringify({
        model: "ornith-1.5:9b",
        message: { role: "assistant", content: "Auto reply via local Ollama: I checked the workspace and everything looks good." },
        done: true
      }));
    } else if (req.url && req.url.includes("/v1/chat/completions")) {
      autoRouteHits++;
      res.end(JSON.stringify({
        id: "ollama-1",
        choices: [{ message: { role: "assistant", content: "Auto reply via local Ollama: I checked the workspace and everything looks good." }, finish_reason: "stop" }]
      }));
    } else {
      res.end(JSON.stringify({ ok: true }));
    }
  });
});

const mockRouter = http.createServer((req, res) => {
  let body = "";
  req.on("data", c => body += c);
  req.on("end", () => {
    res.writeHead(200, { "Content-Type": "application/json" });
    if (req.url && req.url.includes("/v1/chat/completions")) {
      autoRouteHits++;
      res.end(JSON.stringify({
        id: "router-1",
        choices: [{ message: { role: "assistant", content: "Auto reply via AI router: I checked the workspace and everything looks good." }, finish_reason: "stop" }]
      }));
    } else {
      res.end(JSON.stringify({ status: "ok", data: [{ id: "reasoning" }, { id: "fast" }] }));
    }
  });
});

const listenSafe = (srv, port) => new Promise(resolve => {
  srv.on("error", () => resolve(false));
  srv.listen(port, "127.0.0.1", () => resolve(true));
});
const ollamaUp = await listenSafe(mockOllama, 11434);
const routerUp = await listenSafe(mockRouter, 4000);
pass(`Mock servers: Ollama(:11434)=${ollamaUp}, Router(:4000)=${routerUp}`);

// Keep test prompts on the mock server even under high build load.
if (!ollamaUp) throw new Error("Mock Ollama needs port 11434");
fs.writeFileSync(path.join(HOME_DIR, "agent_providers.json"), JSON.stringify({
  local: {policy:"always"},
  providers: {kilo:{enabled:false},pollinations:{enabled:false},lmstudio:{enabled:false}}
}));

// 2. Start real OSminiAI dashboard
const appEnv = { ...process.env, OSMINIAI_NO_OPEN: "1", OSMINIAI_FREE_STACK_DIR: STACK_DIR };
const app = spawn(BIN, [
  "ui", "--home", HOME_DIR, "--port", String(UI_PORT),
  "--no-mini", "--no-update-check", "--no-open"
], { stdio: ["ignore", "pipe", "pipe"], env: appEnv });

let appErr = "";
app.stderr.on("data", d => appErr += d.toString());

let ready = false;
for (let i = 0; i < 60; i++) {
  try {
    const r = await fetch(`http://127.0.0.1:${UI_PORT}/ui`);
    if (r.ok) { ready = true; break; }
  } catch {}
  await sleep(250);
}
if (!ready) {
  console.error("OSminiAI failed to start:", appErr.slice(-1000));
  process.exit(1);
}
pass("OSminiAI dashboard running on :" + UI_PORT);

// Seed a workspace file and a Connected external agent in Team
await fetch(`http://127.0.0.1:${UI_PORT}/v1/vfs/file`, {
  method: "POST",
  headers: { "Content-Type": "application/json", "Origin": `http://127.0.0.1:${UI_PORT}` },
  body: JSON.stringify({ session: "default", path: "shop/inventory.csv", content: "item,price\nBlue Vase,45\n" })
});
const teamRes = await fetch(`http://127.0.0.1:${UI_PORT}/api/team/message`, {
  method: "POST",
  headers: { "Content-Type": "application/json", "Origin": `http://127.0.0.1:${UI_PORT}` },
  body: JSON.stringify({ bot: "Claude Code", text: "Check tests" })
});
if (teamRes.ok) pass("Seeded Connected agent 'Claude Code' in Team");
else bad("Failed to seed Connected agent: HTTP " + teamRes.status);

// 3. Launch headless Chrome via CDP
const chromeBin = process.env.CHROME_BIN || ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"].find(c =>
  (process.env.PATH || "").split(":").some(d => { try { fs.accessSync(path.join(d, c), fs.constants.X_OK); return true; } catch { return false; } })
);
if (!chromeBin) {
  console.error("No Chrome/Chromium binary found in PATH");
  process.exit(1);
}

const ch = spawn(chromeBin, [
  "--headless=new", "--no-sandbox", "--disable-gpu", "--hide-scrollbars",
  "--user-data-dir=" + PROF_DIR,
  "--remote-debugging-port=" + CDP_PORT,
  "about:blank"
], { stdio: "ignore" });

let targets;
for (let i = 0; i < 60; i++) {
  try {
    targets = await (await fetch(`http://127.0.0.1:${CDP_PORT}/json`)).json();
    if (targets.some(t => t.type === "page")) break;
  } catch {}
  await sleep(250);
}
const page = targets.find(t => t.type === "page");
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise(r => ws.onopen = r);

let cid = 0;
const pending = new Map();
const consoleErrors = [];
ws.onmessage = e => {
  const m = JSON.parse(e.data);
  if (m.id && pending.has(m.id)) { pending.get(m.id)(m); pending.delete(m.id); }
  if (m.method === "Runtime.consoleAPICalled" && m.params.type === "error") {
    consoleErrors.push(m.params.args.map(a => a.value || a.description || "").join(" "));
  }
  if (m.method === "Runtime.exceptionThrown") {
    consoleErrors.push("EXCEPTION: " + (m.params.exceptionDetails?.exception?.description || m.params.exceptionDetails?.text || "unknown"));
  }
};
const send = (method, params = {}) => new Promise(r => {
  const id = ++cid;
  pending.set(id, r);
  ws.send(JSON.stringify({ id, method, params }));
});
const ev = async expr => {
  const r = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true });
  if (r.result?.exceptionDetails) {
    throw new Error(r.result.exceptionDetails.exception?.description || r.result.exceptionDetails.text);
  }
  return r.result?.result?.value;
};
const shot = async name => {
  await sleep(450);
  const s = await send("Page.captureScreenshot", { format: "png" });
  const p = path.join(OUT_DIR, name);
  fs.writeFileSync(p, Buffer.from(s.result.data, "base64"));
  return p;
};

try {
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  await send("Page.enable");
  await send("Runtime.enable");

  await send("Page.navigate", { url: `http://127.0.0.1:${UI_PORT}/ui` });
  await sleep(2200);

  const updatesOpened = await ev(`(() => {
    const version = document.querySelector("#shell-topbar #version-pill");
    const popover = document.getElementById("updates-popover");
    if (!document.body.classList.contains("shell-ready") ||
        !document.querySelector("#shell-your-agents, .shell-sidebar") ||
        !version?.getClientRects().length || !popover?.hidden) return false;
    version.click();
    const opened = !popover.hidden && popover.getClientRects().length > 0 &&
      getComputedStyle(popover).visibility === "visible";
    version.click();
    return opened && popover.hidden;
  })()`);
  if (!updatesOpened) throw new Error("Desktop shell or Updates popover failed: " + consoleErrors.join("\n"));
  pass("Desktop sidebar loaded and top bar version opens and closes Updates");

  // Check initial shell + populated connected agent + Overview panel + nav icons
  const init = await ev(`({
    shellReady: document.body.classList.contains("shell-ready"),
    activePanel: document.querySelector(".panel.active")?.id,
    hasConnectedAgent: document.getElementById("shell-sidebar").textContent.includes("Claude Code"),
    hasRawIdInOverview: /\(reason-(smart|fast|deep)\)/.test(document.getElementById("shell-agent-panel").querySelector(".shell-panel-pane.active")?.textContent || ""),
    hasSchedulesTab: [...document.querySelectorAll("#shell-agent-panel .shell-panel-tab")].some(t => /^Schedules$/i.test(t.textContent.trim())),
    footerText: [...document.querySelectorAll(".shell-sidebar-footer button")].map(b => b.textContent.trim()),
    overflow1440: document.documentElement.scrollWidth > window.innerWidth
  })`);
  console.log("INIT:", JSON.stringify(init));
  if (init.shellReady && init.activePanel === "bot-chat") pass("Shell loaded with Chat as home");
  else bad("Shell init unexpected: " + JSON.stringify(init));
  if (init.hasConnectedAgent) pass("Populated Connected agent 'Claude Code' appears in sidebar");
  else bad("Connected agent 'Claude Code' missing from sidebar");
  if (!init.hasRawIdInOverview) pass("No raw model ID like (reason-smart) in Overview tab");
  else bad("Raw model ID leaked in Overview tab");
  if (!init.hasSchedulesTab) pass("Schedules tab stays hidden");
  else bad("Schedules tab appeared");
  if (!init.overflow1440) pass("No horizontal overflow at 1440x900");
  else bad("Horizontal overflow at 1440x900");


  // --- Stage 1 fix checks: New agent smart private & safe sharing defaults ---
  await ev(`document.getElementById("shell-btn-new-agent").click()`);
  await sleep(300);
  const newModalChecks = await ev(`(() => {
    const n = document.getElementById("shell-new-name");
    const p = document.getElementById("shell-new-purpose");
    const priv = document.getElementById("shell-new-private");
    n.value = "Private Tax Notes";
    p.value = "Keep my personal tax records";
    n.dispatchEvent(new Event("input", { bubbles: true }));
    p.dispatchEvent(new Event("input", { bubbles: true }));
    const autoPrivOnSensitive = priv ? priv.checked : null;
    n.value = "Shop Helper";
    p.value = "Help organize shop files and answer questions about inventory.";
    n.dispatchEvent(new Event("input", { bubbles: true }));
    p.dispatchEvent(new Event("input", { bubbles: true }));
    const autoPrivOnGeneric = priv ? priv.checked : null;
    return { hasPrivCheckbox: !!priv, autoPrivOnSensitive, autoPrivOnGeneric };
  })()`);
  console.log("NEW MODAL CHECKS:", JSON.stringify(newModalChecks));
  if (newModalChecks.hasPrivCheckbox && newModalChecks.autoPrivOnSensitive === true && newModalChecks.autoPrivOnGeneric === false) {
    pass("New agent auto-marks private only on sensitive wording and lets user toggle it");
  } else {
    bad("New agent smart private check failed: " + JSON.stringify(newModalChecks));
  }
  await shot("stage2-e-new-agent.png");
  await ev(`document.getElementById("shell-new-submit").click()`);
  await sleep(1200);

  // Verify new agent did NOT silently widen sharing (read_workspace_chat=false, read_workspace_files=false, private=false)
  const createdAgents = await (await fetch(`http://127.0.0.1:${UI_PORT}/api/agents`)).json();
  const shopAgent = (createdAgents.agents || createdAgents).find(a => a.name === "Shop Helper");
  if (shopAgent && shopAgent.private === false && shopAgent.read_workspace_chat === false && shopAgent.read_workspace_files === false) {
    pass("New agent defaults are safe (private=false, read_workspace_chat=false, read_workspace_files=false)");
  } else {
    bad("New agent defaults wrong: " + JSON.stringify(shopAgent));
  }

  // Verify update pill hidden when no update exists + friendly skill names in Overview
  const stage1Polish = await ev(`(() => {
    const upd = document.getElementById("update-pill");
    const updHidden = !upd || upd.hidden || getComputedStyle(upd).display === "none";
    const ovText = document.getElementById("shell-agent-panel").innerText;
    return { updHidden, hasFriendlySkill: /Blender Preview|Local Image Generate|Page Snapshot/.test(ovText) };
  })()`);
  if (stage1Polish.updHidden) pass("Updates pill hidden when no update exists");
  else bad("Updates pill still visible with no update");
  if (stage1Polish.hasFriendlySkill) pass("Friendly skill names shown in side panel");
  else bad("Friendly skill names missing: " + JSON.stringify(stage1Polish));

  // Verify Private agent disables Share Team chat in side panel
  await ev(`(() => {
    const items = [...document.querySelectorAll("#shell-sidebar .shell-agent-item")];
    const lp = items.find(el => el.textContent.includes("Local Private"));
    if (lp) lp.click();
  })()`);
  await sleep(500);
  const privShareCheck = await ev(`(() => {
    const ovFeed = document.getElementById("shell-ov-feed");
    const feedInputs = ovFeed ? [ovFeed] : [];
    const gpuMenuOpen = document.getElementById("shell-composer-menu-btn");
    if (gpuMenuOpen) gpuMenuOpen.click();
    const menu = document.getElementById("shell-composer-menu");
    const gpuBtn = menu ? [...menu.querySelectorAll("button")].find(b => /Rented GPU/i.test(b.textContent || "")) : null;
    const gpuBlocked = !gpuBtn || gpuBtn.disabled || gpuBtn.getAttribute("aria-disabled") === "true" || gpuBtn.classList.contains("disabled");
    if (gpuMenuOpen) gpuMenuOpen.click();
    return { feedDisabled: feedInputs.length > 0 && feedInputs.every(i => i.disabled && !i.checked), gpuBlocked };
  })()`);
  if (privShareCheck.feedDisabled && privShareCheck.gpuBlocked) pass("Private agent disables Share Team chat and blocks Rented GPU from chat");
  else bad("Private agent consistency check failed: " + JSON.stringify(privShareCheck));

  // Switch back to Shop Helper and test Stage 2 '+' composer menu, Make image from chat, and Auto chat
  await ev(`(() => {
    const items = [...document.querySelectorAll("#shell-sidebar .shell-agent-item")];
    const sh = items.find(el => el.textContent.includes("Shop Helper"));
    if (sh) sh.click();
  })()`);
  await sleep(500);

  // Open '+' menu and screenshot it
  await ev(`document.getElementById("shell-composer-menu-btn").click()`);
  await sleep(300);
  const menuItems = await ev(`[...document.querySelectorAll("#shell-composer-menu button")].map(b => b.textContent.trim())`);
  if (menuItems.length >= 5) pass("Single '+' composer menu holds extra actions: " + menuItems.join(", "));
  else bad("Composer menu incomplete: " + JSON.stringify(menuItems));
  await shot("stage2-b-composer-menu.png");

  // Trigger Make image from chat via plain words and verify inline guidance/progress card
  await ev(`document.getElementById("shell-composer-menu-btn").click()`);
  await ev(`(() => {
    const inp = document.getElementById("bot-input");
    inp.value = "make an image of a cobalt blue ceramic vase";
    inp.dispatchEvent(new Event("input", { bubbles: true }));
    document.getElementById("bot-send").requestSubmit();
  })()`);
  for (let i=0; i<80; i++) {
    if (await ev(`!document.getElementById("bot-input").disabled && /Setup needed|ComfyUI/i.test(document.getElementById("bot-thread").innerText)`)) break;
    await sleep(250);
  }
  const mediaCardCheck = await ev(`(() => {
    const threadText = document.getElementById("bot-thread").innerText;
    return { hasMediaCard: /image|ComfyUI|This PC|Set up/i.test(threadText), snippet: threadText.slice(-180) };
  })()`);
  if (mediaCardCheck.hasMediaCard) pass("Plain-word 'make an image' renders inline media/setup card in chat");
  else bad("Make image from chat did not render inline card: " + JSON.stringify(mediaCardCheck));

  // Verify real Auto chat still works on Shop Helper
  await ev(`(() => {
    const inp = document.getElementById("bot-input");
    inp.value = "Check my shop workspace status.";
    inp.dispatchEvent(new Event("input", { bubbles: true }));
    document.getElementById("bot-send").requestSubmit();
  })()`);
  let gotAutoReply = false;
  for (let i = 0; i < 40; i++) {
    await sleep(300);
    const txt = await ev(`document.getElementById("bot-thread").textContent`);
    if (txt.includes("Auto reply via")) { gotAutoReply = true; break; }
  }
  if (gotAutoReply && autoRouteHits > 0) pass("Real chat sent through Auto routing path (hits=" + autoRouteHits + ") and reply rendered");
  else bad("Auto routing chat failed");

  // Verify workspace file appears in agent Files list (via real /v1/vfs!)
  const filesVisible = await ev(`document.getElementById("shell-agent-panel").innerText.includes("inventory.csv")`);
  if (filesVisible) pass("Workspace file shop/inventory.csv appears in agent panel Files list");
  else bad("Workspace file missing from agent panel Files list");

  await shot("stage2-a-home.png");



  // AI setup: verify 4 boxes at top, 3 of 4 keys saved openly, no switchboard jargon, no "not tested", no "separate from agent chat"
  await ev(`[...document.querySelectorAll(".shell-sidebar-footer button")].find(b => b.textContent.includes("AI setup")).click()`);
  await sleep(1000);
  const aiCheck = await ev(`(() => {
    const home = document.getElementById("shell-ai-home");
    const txt = home ? home.innerText : "";
    const low = txt.toLowerCase();
    return {
      activePanel: document.querySelector(".panel.active")?.id,
      boxCount: document.querySelectorAll("#shell-ai-boxes > *").length,
      boxesNearTop: document.getElementById("shell-ai-boxes").getBoundingClientRect().top < 260,
      has3of4: txt.includes("3 of 4 keys saved") && !txt.includes("3 of 4 connected"),
      hasKeySaved: txt.includes("Key saved"),
      hasSwitchboard: low.includes("switchboard"),
      hasNotTested: low.includes("not tested"),
      hasSeparateFromChat: low.includes("separate from agent chat"),
      overflow: document.documentElement.scrollWidth > window.innerWidth
    };
  })()`);
  console.log("AI CHECK:", JSON.stringify(aiCheck));
  if (aiCheck.boxCount === 4 && aiCheck.boxesNearTop && aiCheck.has3of4 && aiCheck.hasKeySaved && !aiCheck.hasSwitchboard && !aiCheck.hasNotTested && !aiCheck.hasSeparateFromChat) {
    pass("AI setup: 4 boxes at top, 3 of 4 keys saved openly, no switchboard/not-tested/separate-from-chat jargon");
  } else {
    bad("AI setup check failed: " + JSON.stringify(aiCheck));
  }
  await shot("live-b-ai-setup.png");
  pass("Captured live-b-ai-setup.png");

  // Test all 4 sub-views with back buttons
  for (const [openId, viewId, backId, label] of [
    ["shell-open-pc", "shell-pc-view", "shell-pc-back", "This PC"],
    ["shell-open-cloud", "shell-cloud-view", "shell-cloud-back", "Free cloud AI"],
    ["shell-open-servers", "shell-servers-view", "shell-servers-back", "Servers"],
    ["shell-open-gpu", "shell-gpu-view", "shell-gpu-back", "Rented GPU jobs"],
  ]) {
    await ev(`document.getElementById(${JSON.stringify(openId)}).click()`);
    await sleep(500);
    const vis = await ev(`!document.getElementById(${JSON.stringify(viewId)}).hidden && document.getElementById("shell-ai-home").hidden`);
    if (vis) {
      pass("AI setup box opens dedicated sub-view: " + label);
      if (viewId === "shell-pc-view") {
        const hasComfyUi = await ev(`!!document.getElementById("shell-comfy-setup") && !!document.getElementById("shell-comfy-dir-input") && !!document.getElementById("shell-wf-save")`);
        if (hasComfyUi) pass("This PC sub-view shows ComfyUI folder and custom workflow setup UI");
        else bad("This PC ComfyUI setup UI missing");
        await shot("stage2-d-this-pc.png");
      }
    } else {
      bad("Sub-view did not open properly: " + label);
    }
    if (viewId === "shell-gpu-view") {
      const gpuInfo = await ev(`(() => {
        const v = document.getElementById("shell-gpu-view");
        const t = v.innerText.toLowerCase();
        return {
          hasLicensesDetails: !!v.querySelector("details.shell-gpu-licenses"),
          hasDinov3: v.textContent.includes("DINOv3"),
          hasSeparate: t.includes("separate from agent chat"),
          hasHowItWorks: v.innerText.includes("How it works")
        };
      })()`);
      if (gpuInfo.hasLicensesDetails && gpuInfo.hasDinov3 && !gpuInfo.hasSeparate && gpuInfo.hasHowItWorks) {
        pass("Rented GPU view matches preview c (How it works, collapsed licenses w/ DINOv3, no separate-from-chat)");
      } else {
        bad("Rented GPU view check failed: " + JSON.stringify(gpuInfo));
      }
      await shot("live-c-rented-gpu.png");
      pass("Captured live-c-rented-gpu.png");
    }
    await ev(`document.getElementById(${JSON.stringify(backId)}).click()`);
    await sleep(400);
  }

  // Test 1280x720 viewport on Home and AI setup
  await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 720, deviceScaleFactor: 1, mobile: false });
  await sleep(400);
  const ovAi720 = await ev(`document.documentElement.scrollWidth > window.innerWidth`);
  await ev(`document.querySelector("#shell-sidebar .shell-agent-item, #shell-agent-list button").click()`);
  await sleep(500);
  const ovHome720 = await ev(`document.documentElement.scrollWidth > window.innerWidth`);
  if (!ovAi720 && !ovHome720) pass("Zero horizontal overflow at 1280x720 on Home and AI setup");
  else bad(`Horizontal overflow at 1280x720: ai=${ovAi720}, home=${ovHome720}`);
  await shot("live-e-1280x720.png");
  pass("Captured live-e-1280x720.png");

  // Check routing settings and saved policy through the dashboard.
  const localControls = await ev(`(async () => {
    if (document.querySelector('[data-shell-nav="auto-agent"], #shell-auto-agent')) return false;
    document.querySelector('[data-shell-nav="settings"]').click();
    document.querySelector('#shell-settings-bar [data-sub-panel="overview"]').click();
    const panel = document.querySelector("#overview #model-routing");
    const selector = panel.querySelector("select");
    const checkbox = panel.querySelector('input[type="checkbox"]');
    const load = panel.querySelector("small");
    const saved = async policy => {
      for (let i = 0; i < 100 && (selector.disabled || !load.textContent); i++)
        await new Promise(resolve => setTimeout(resolve, 50));
      const data = await (await fetch("/api/agent/providers")).json();
      return !panel.hidden && !selector.disabled && !checkbox.disabled &&
        selector.value === policy && checkbox.checked === (policy !== "never") &&
        data.local.policy === policy && !!load.textContent;
    };
    if (!await saved("always")) return false;
    selector.value = "idle";
    selector.dispatchEvent(new Event("change"));
    if (!await saved("idle")) return false;
    checkbox.click();
    if (!await saved("never")) return false;
    selector.value = "always";
    selector.dispatchEvent(new Event("change"));
    if (!await saved("always")) return false;
    const paid = panel.querySelectorAll('input[type="checkbox"]')[1];
    for (const enabled of [true, false]) {
      paid.click();
      for (let i = 0; i < 100 && paid.disabled; i++) await new Promise(resolve => setTimeout(resolve, 50));
      const data = await (await fetch("/api/agent/providers")).json();
      if (data.allow_paid !== enabled || !data.key_tip || !panel.textContent.includes(data.key_tip)) return false;
    }
    const post = (path, body) => fetch(path, {method:"POST",headers:{"Content-Type":"application/json"},body:JSON.stringify(body)});
    const run = await (await post("/api/bots/run", {task:"Check status",bot:"Test helper",model:"ollama",max_steps:0})).json();
    for (const id of ["activity","team"]) {
      document.querySelector('#shell-settings-bar [data-sub-panel="'+id+'"]').click();
      const selector = id === "activity" ? "#watch-view .bot-runs" : "#team .bot-runs";
      for (let i=0; i<100 && !document.querySelector(selector); i++) await new Promise(resolve => setTimeout(resolve, 50));
      const card = document.querySelector(selector);
      if (!card) return false;
      for (let i = 0; i < 100 && !card.textContent.includes("Test helper"); i++)
        await new Promise(resolve => setTimeout(resolve, 50));
      if (!card.innerText.includes(run.pick.model) || !card.innerText.includes("Check status")) return false;
      if (id === "activity") {
        for (let i=0; i<100 && !document.querySelector("#watch-raw-feed")?.textContent.includes(run.pick.activity_line); i++)
          await new Promise(resolve => setTimeout(resolve, 50));
        if (!document.querySelector("#watch-raw-feed")?.innerText.includes(run.pick.activity_line)) return false;
      }
    }
    return (await (await fetch("/api/activity")).json()).events.some(e => e.message === run.pick.activity_line);
  })()`);
  if (localControls) pass("Routing settings persist and Team and Activity show picks");
  else bad("Check routing controls and recent bot runs");

  // Files & undo + Settings + legacy hash
  await ev(`[...document.querySelectorAll(".shell-sidebar-footer button")].find(b => b.textContent.includes("Files")).click()`);
  await sleep(400);
  await ev(`[...document.querySelectorAll("#shell-files-bar button")].forEach(b => b.click())`);
  await ev(`[...document.querySelectorAll(".shell-sidebar-footer button")].find(b => b.textContent.includes("Settings")).click()`);
  await sleep(400);
  await ev(`[...document.querySelectorAll("#shell-settings-bar button")].forEach(b => b.click())`);
  pass("Clicked Files & undo and all Settings tabs");

  await send("Page.navigate", { url: `http://127.0.0.1:${UI_PORT}/ui#team` });
  await sleep(800);
  const hashPanel = await ev(`document.querySelector(".panel.active")?.id`);
  if (hashPanel === "team") pass("Legacy #team hash still works");
  else bad("Legacy #team hash landed on: " + hashPanel);

  if (consoleErrors.length === 0) pass("Zero console errors across entire browser run");
  else bad("Console errors: " + JSON.stringify(consoleErrors));
} catch (err) {
  bad("Test threw: " + err.stack);
} finally {
  ws.close();
  ch.kill("SIGTERM");
  app.kill("SIGTERM");
  mockOllama.close();
  mockRouter.close();
  await sleep(600);
  fs.rmSync(PROF_DIR, { recursive: true, force: true });
  fs.rmSync(HOME_DIR, { recursive: true, force: true });
  fs.rmSync(STACK_DIR, { recursive: true, force: true });
  process.exit(fail);
}
