(function () {
  "use strict";

  function ready(fn) {
    if (document.readyState === "loading") {
      document.addEventListener("DOMContentLoaded", fn);
    } else {
      fn();
    }
  }

  function $(id) {
    return document.getElementById(id);
  }

  function el(tag, attrs, children) {
    var node = document.createElement(tag);
    if (attrs) {
      Object.keys(attrs).forEach(function (k) {
        var v = attrs[k];
        if (v === undefined || v === null || v === false) return;
        if (k === "class") node.className = v;
        else if (k === "text") node.textContent = v;
        else if (k === "onclick" && typeof v === "function") node.addEventListener("click", v);
        else if (k === "onchange" && typeof v === "function") node.addEventListener("change", v);
        else if (k === "oninput" && typeof v === "function") node.addEventListener("input", v);
        else if (k === "hidden") node.hidden = !!v;
        else if (v === true) node.setAttribute(k, "");
        else node.setAttribute(k, String(v));
      });
    }
    if (children) {
      (Array.isArray(children) ? children : [children]).forEach(function (c) {
        if (c === null || c === undefined || c === false) return;
        if (typeof c === "string" || typeof c === "number") {
          node.appendChild(document.createTextNode(String(c)));
        } else {
          node.appendChild(c);
        }
      });
    }
    return node;
  }

  async function fetchJson(url, options) {
    var res = await fetch(url, options);
    var text = await res.text();
    var data = {};
    try {
      data = text ? JSON.parse(text) : {};
    } catch (_) {
      data = { error: text };
    }
    if (!res.ok) {
      throw new Error(data.error || ("HTTP " + res.status));
    }
    return data;
  }

  async function fetchFirstOk(urls) {
    for (var i = 0; i < urls.length; i++) {
      try {
        var res = await fetch(urls[i]);
        if (res.ok) {
          return await res.json();
        }
      } catch (_) {}
    }
    return null;
  }

  function showToast(msg) {
    try {
      var t = $("toast");
      if (!t) return;
      t.textContent = msg;
      t.style.display = "block";
      clearTimeout(showToast._timer);
      showToast._timer = setTimeout(function () {
        t.style.display = "none";
      }, 2400);
    } catch (_) {}
  }

  function initials(name) {
    var parts = String(name || "A").trim().split(/\s+/).filter(Boolean);
    if (!parts.length) return "A";
    if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
    return (parts[0][0] + parts[1][0]).toUpperCase();
  }

  function plainAiLabel(agent) {
    if (!agent) return "";
    if (agent.private || agent.model === "local-private") return "Private · this PC only";
    if (agent.use_local_router) return "Auto · picked for this PC";
    if (agent.model === "reason-fast") return "Free cloud · Quick answers";
    if (agent.model === "reason-smart" || agent.model === "reason-deep") {
      return "Free cloud · Writing and planning";
    }
    if (agent.model === "burst-llm") return "Rented GPU · retired model";
    var url = String(agent.base_url || "").replace(/\/+$/, "");
    if (url === "http://127.0.0.1:11434/v1") return "This PC (Ollama)";
    return "Custom AI";
  }

  function toolModeLabel(mode) {
    if (mode === "off") return "Chat only";
    if (mode === "read-only") return "Can only read";
    if (mode === "ask") return "Ask me before changes";
    if (mode === "auto") return "Make changes without asking";
    return "Can only read";
  }

  function overrideModeLabel(mode) {
    if (mode === "force_local") return "Prefer this PC (local first)";
    if (mode === "force_cloud") return "Prefer online (when not private)";
    return "Auto (best fit for this PC)";
  }

  function usesLocalStackOrOllama(agent) {
    if (!agent) return true;
    var url = String(agent.base_url || "").replace(/\/+$/, "");
    return (
      !!agent.use_local_router ||
      !!agent.private ||
      agent.model === "local-private" ||
      url === "http://127.0.0.1:4000/v1" ||
      url === "http://127.0.0.1:11434/v1" ||
      url === ""
    );
  }

  function formatRelTime(ms) {
    if (!ms) return "";
    try {
      return new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    } catch (_) {
      return "";
    }
  }

  function currentSessionId() {
    var sel = $("session");
    return (sel && sel.value) || "default";
  }

  var SENSITIVE_PRIVATE_RE = /(?:\b(?:private|personal|adult|nsfw|confidential|secret|medical|tax|banking|diary|journal)\b|\b18\+)/i;

  function isAgentPrivate(agent) {
    return !!(agent && (agent.private || agent.model === "local-private"));
  }

  function formatSkillName(slug) {
    var raw = String(slug || "").trim();
    if (!raw) return "";
    return raw
      .replace(/[-_]+/g, " ")
      .replace(/\s+/g, " ")
      .replace(/\b\w/g, function (ch) {
        return ch.toUpperCase();
      });
  }

  function money(x) {
    return x == null || isNaN(Number(x)) ? "unknown" : "$" + Number(x).toFixed(2);
  }

  function cleanWorkspacePath(raw) {
    if (typeof raw !== "string") return "";
    var s = raw
      .trim()
      .replace(/^["'`]+|["'`,;)\]}]+$/g, "")
      .replace(/\\/g, "/")
      .replace(/^\.\//, "")
      .replace(/^\/+/, "");
    if (!s || s === "." || s.length > 240 || s.indexOf("..") !== -1 || s.indexOf("://") !== -1 || s[0] === "-") {
      return "";
    }
    return s;
  }

  function extractFilesFromToolSteps(steps) {
    var out = [];
    if (!Array.isArray(steps)) return out;
    function pushPath(raw) {
      var clean = cleanWorkspacePath(raw);
      if (clean && out.indexOf(clean) === -1) out.push(clean);
    }
    function extractFromObj(obj) {
      if (!obj || typeof obj !== "object") return;
      ["workspace_path", "path", "file_path", "output_path"].forEach(function (k) {
        if (typeof obj[k] === "string") pushPath(obj[k]);
      });
      if (obj.job && typeof obj.job === "object") extractFromObj(obj.job);
    }
    function extractFromText(text) {
      if (typeof text !== "string" || !text.trim()) return;
      try {
        var parsed = JSON.parse(text);
        if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
          extractFromObj(parsed);
          return;
        }
      } catch (_) {}
      var jsonKeyRe = /"(?:workspace_path|file_path|output_path|path)"\s*:\s*"([^"]+)"/g;
      var m;
      while ((m = jsonKeyRe.exec(text)) !== null) pushPath(m[1]);
      var kvRe = /\b(?:workspace_path|file_path|output_path|path)=(?:"([^"]+)"|'([^']+)'|([^\s,;)\]}'"]+))/g;
      while ((m = kvRe.exec(text)) !== null) pushPath(m[1] || m[2] || m[3]);
      var mediaRe = /(?:^|[\s"'`=(\[{])(media\/[^\s"'`,;)\]}]+)/g;
      while ((m = mediaRe.exec(text)) !== null) pushPath(m[1]);
    }
    var fileTools = {
      vfs_write: true,
      vfs_append: true,
      write_file: true,
      edit_file: true,
      media_generate: true
    };
    steps.forEach(function (step) {
      if (!step || step.ok !== true) return;
      if (!fileTools[step.tool]) return;
      extractFromObj(step);
      extractFromText(step.args_summary);
      extractFromText(step.output_preview);
    });
    return out;
  }

  function hexToBytes(hex) {
    var clean = String(hex || "").trim();
    var len = Math.floor(clean.length / 2);
    var out = new Uint8Array(len);
    for (var i = 0; i < len; i++) {
      out[i] = parseInt(clean.substr(i * 2, 2), 16) || 0;
    }
    return out;
  }

  function isImagePath(fpath) {
    return /\.(png|jpe?g|gif|webp)$/i.test(String(fpath || ""));
  }

  function mimeForPath(fpath) {
    var lower = String(fpath || "").toLowerCase();
    if (/\.png$/.test(lower)) return "image/png";
    if (/\.jpe?g$/.test(lower)) return "image/jpeg";
    if (/\.gif$/.test(lower)) return "image/gif";
    if (/\.webp$/.test(lower)) return "image/webp";
    if (/\.mp4$/.test(lower)) return "video/mp4";
    if (/\.webm$/.test(lower)) return "video/webm";
    if (/\.json$/.test(lower)) return "application/json";
    if (/\.svg$/.test(lower)) return "image/svg+xml";
    if (/\.(md|txt|js|ts|css|html|rs|py|yaml|yml|toml)$/.test(lower)) return "text/plain;charset=utf-8";
    return "application/octet-stream";
  }

  function detectMediaIntent(text) {
    var trimmed = String(text || "").trim();
    if (!trimmed) return null;
    var imgMatch = trimmed.match(
      /^(?:please\s+)?(?:make|generate|create|draw|render)\s+(?:me\s+)?(?:an?\s+)?(?:image|picture|photo|illustration|artwork)(?:\s+of|\s+about|\s*[:,-])?\s*(.*)$/i
    );
    if (imgMatch) {
      return { category: "image", prompt: (imgMatch[1] || "").trim() };
    }
    var vidMatch = trimmed.match(
      /^(?:please\s+)?(?:make|generate|create|render)\s+(?:me\s+)?(?:a\s+)?(?:video|clip|animation)(?:\s+of|\s+about|\s*[:,-])?\s*(.*)$/i
    );
    if (vidMatch) {
      return { category: "video", prompt: (vidMatch[1] || "").trim() };
    }
    return null;
  }

  function clickLegacyPanel(panelId) {
    var btn = document.querySelector('nav button[data-panel="' + panelId + '"]');
    if (btn) btn.click();
  }

  function makeSwitchRow(labelText, inputId) {
    var input = el("input", { type: "checkbox", id: inputId, class: "shell-switch-input" });
    var row = el("label", { class: "shell-switch-row", for: inputId }, [
      el("span", { class: "shell-switch-label", text: labelText }),
      input,
      el("span", { class: "shell-switch-track", "aria-hidden": "true" })
    ]);
    return { row: row, input: input };
  }

  var FILES_PANELS = ["files", "snapshots"];
  var SETTINGS_PANELS = ["overview", "tools", "adapters", "team", "skills", "activity"];
  var PANEL_TITLES = {
    "bot-chat": "Chat",
    "free-stack": "AI setup",
    files: "Files & undo",
    snapshots: "Files & undo",
    overview: "Settings · Overview",
    tools: "Settings · Tools",
    adapters: "Settings · Connected AI apps",
    team: "Settings · Team & Remote",
    skills: "Settings · Skills library",
    activity: "Settings · Activity"
  };
  var AI_SUBVIEW_LABELS = {
    pc: "This PC",
    cloud: "Free cloud AI",
    gpu: "Rented GPU jobs",
    servers: "Servers & other computers"
  };

  function initShell() {
    try {
      if (document.body.classList.contains("shell-ready")) return;

      var layout = document.querySelector(".layout");
      var mainEl = document.querySelector("main");
      if (!layout || !mainEl) return;

      var shellState = {
        panel: "bot-chat",
        aiSubView: null, // null | "pc" | "cloud" | "gpu" | "servers"
        detailsOpen: window.innerWidth > 960,
        activeSideTab: "overview",
        agents: [],
        team: null,
        stackStatus: null,
        localRecs: null,
        serversInfo: null,
        searchQuery: "",
        lastFilesPanel: "files",
        lastSettingsPanel: "overview",
        agentFiles: {},
        pendingChatMessage: {},
        inlinePaidApproval: null,
        agentToolPending: null,
        resentPaidApprovals: {},
        pendingApprovals: [],
        activeMediaPoll: null,
        dockMode: null
      };

      // ==================== 1. Build Sidebar ====================
      var newAgentBtn = el("button", {
        type: "button",
        id: "shell-btn-new-agent",
        class: "shell-new-agent-btn",
        text: "+ New agent"
      });
      var searchInput = el("input", {
        type: "search",
        id: "shell-sidebar-search",
        placeholder: "Search agents",
        "aria-label": "Search agents and runs"
      });

      var yourAgentsCount = el("span", { class: "shell-nav-count", text: "0" });
      var yourAgentsList = el("div", { class: "shell-agent-list", id: "shell-your-agents" });
      var yourAgentsSec = el("div", { class: "shell-nav-section" }, [
        el("div", { class: "shell-nav-heading" }, [el("span", { text: "Your agents" }), yourAgentsCount]),
        yourAgentsList
      ]);

      var connectedCount = el("span", { class: "shell-nav-count", text: "0" });
      var connectedList = el("div", { class: "shell-agent-list", id: "shell-connected-agents" });
      var connectedSec = el("div", { class: "shell-nav-section", hidden: true }, [
        el("div", { class: "shell-nav-heading" }, [el("span", { text: "Connected agents" }), connectedCount]),
        connectedList
      ]);

      var runsCount = el("span", { class: "shell-nav-count", text: "0" });
      var runsList = el("div", { class: "shell-agent-list", id: "shell-runs-list" });
      var runsSec = el("div", { class: "shell-nav-section", hidden: true }, [
        el("div", { class: "shell-nav-heading" }, [el("span", { text: "Runs" }), runsCount]),
        runsList
      ]);

      var searchEmpty = el("div", { class: "shell-empty-hint", hidden: true, text: "No matching agents or runs." });

      var footerAiBtn = el("button", {
        type: "button",
        class: "shell-footer-btn",
        "data-shell-nav": "ai-setup"
      }, [
        el("span", { class: "shell-nav-ic", "aria-hidden": "true", text: "✦" }),
        el("span", { text: "AI setup" })
      ]);
      var footerFilesBtn = el("button", {
        type: "button",
        class: "shell-footer-btn",
        "data-shell-nav": "files"
      }, [
        el("span", { class: "shell-nav-ic", "aria-hidden": "true", text: "▤" }),
        el("span", { text: "Files & undo" })
      ]);
      var footerSettingsBtn = el("button", {
        type: "button",
        class: "shell-footer-btn",
        "data-shell-nav": "settings"
      }, [
        el("span", { class: "shell-nav-ic", "aria-hidden": "true", text: "⚙" }),
        el("span", { text: "Settings" })
      ]);

      var sidebar = el("aside", { id: "shell-sidebar", "aria-label": "OSminiAI navigation" }, [
        el("div", { class: "shell-brand" }, [
          el("div", { class: "shell-brand-left" }, [
            el("div", { class: "mark", "aria-hidden": "true" }),
            el("div", null, [
              el("div", { class: "shell-brand-name", text: "OSminiAI" })
            ])
          ])
        ]),
        el("div", { class: "shell-sidebar-top" }, [newAgentBtn, searchInput]),
        el("div", { class: "shell-sidebar-scroll" }, [yourAgentsSec, connectedSec, runsSec, searchEmpty]),
        el("div", { class: "shell-sidebar-footer" }, [footerAiBtn, footerFilesBtn, footerSettingsBtn])
      ]);

      // ==================== 2. Build Main Column & Topbar ====================
      var mobileMenuBtn = el("button", {
        type: "button",
        id: "shell-mobile-menu",
        class: "ghost",
        "aria-label": "Toggle navigation",
        text: "☰"
      });
      var topbarAvatar = el("span", {
        id: "shell-topbar-avatar",
        class: "shell-avatar shell-topbar-av",
        "aria-hidden": "true",
        hidden: true
      });
      var topbarTitle = el("div", { id: "shell-topbar-title", text: "OSminiAI" });
      var topbarSub = el("span", { id: "shell-topbar-sub", class: "shell-topbar-sub" });
      var detailsToggleBtn = el("button", {
        type: "button",
        id: "shell-toggle-details",
        class: "ghost",
        "aria-expanded": String(shellState.detailsOpen),
        text: "Agent details"
      });

      var wsWrap = el("div", { class: "shell-ws-wrap" });
      var sessionLabel = document.querySelector('header label[for="session"]');
      var sessionSelect = $("session");
      if (sessionLabel) wsWrap.appendChild(sessionLabel);
      if (sessionSelect) wsWrap.appendChild(sessionSelect);

      var topbarRight = el("div", { class: "shell-topbar-right" }, [wsWrap]);
      ["live", "version-pill", "update-pill"].forEach(function (id) {
        var pill = $(id);
        if (pill) topbarRight.appendChild(pill);
      });
      topbarRight.appendChild(detailsToggleBtn);

      var topbar = el("div", { id: "shell-topbar" }, [
        el("div", { class: "shell-topbar-left" }, [mobileMenuBtn, topbarAvatar, topbarTitle, topbarSub]),
        topbarRight
      ]);

      // Hide #update-pill unless an update is actually available or active/failed
      var updatePillEl = $("update-pill");
      function syncUpdatePillVisibility() {
        if (!updatePillEl) return;
        var txt = (updatePillEl.textContent || "").trim().toLowerCase();
        var hideIt =
          !txt ||
          txt === "updates" ||
          txt === "up to date" ||
          txt.indexOf("checking") === 0;
        if (updatePillEl.dataset.updateVisible === "false") hideIt = true;
        else if (updatePillEl.dataset.updateVisible === "true") hideIt = false;
        if (updatePillEl.classList.contains("shell-update-hidden") !== hideIt) {
          updatePillEl.classList.toggle("shell-update-hidden", hideIt);
        }
        if (hideIt !== updatePillEl.hasAttribute("hidden")) {
          if (hideIt) updatePillEl.setAttribute("hidden", "");
          else updatePillEl.removeAttribute("hidden");
        }
        if (hideIt) {
          if (updatePillEl.style.getPropertyValue("display") !== "none" || updatePillEl.style.getPropertyPriority("display") !== "important") {
            updatePillEl.style.setProperty("display", "none", "important");
          }
        } else if (updatePillEl.style.getPropertyValue("display")) {
          updatePillEl.style.removeProperty("display");
        }
      }
      if (updatePillEl) {
        syncUpdatePillVisibility();
        if (window.MutationObserver) {
          setInterval(syncUpdatePillVisibility, 1000);
          new MutationObserver(syncUpdatePillVisibility).observe(updatePillEl, {
            childList: true,
            characterData: true,
            subtree: true,
            attributes: true,
            attributeFilter: ["class", "style", "hidden", "data-update-visible"]
          });
        }
        window.addEventListener("pageshow", syncUpdatePillVisibility);
        document.addEventListener("visibilitychange", function () {
          if (!document.hidden) syncUpdatePillVisibility();
        });
      }

      // ==================== 3. Build Sub-tab Bars ====================
      var filesBar = el("div", { id: "shell-files-bar", role: "tablist", hidden: true }, [
        el("button", { type: "button", class: "shell-subtab", "data-sub-panel": "files", text: "Workspace files" }),
        el("button", { type: "button", class: "shell-subtab", "data-sub-panel": "snapshots", text: "Undo & snapshots" })
      ]);

      var settingsBar = el("div", { id: "shell-settings-bar", role: "tablist", hidden: true }, [
        el("button", { type: "button", class: "shell-subtab", "data-sub-panel": "overview", text: "Overview" }),
        el("button", { type: "button", class: "shell-subtab", "data-sub-panel": "tools", text: "Tools" }),
        el("button", { type: "button", class: "shell-subtab", "data-sub-panel": "adapters", text: "Connected AI apps" }),
        el("button", { type: "button", class: "shell-subtab", "data-sub-panel": "team", text: "Team & Remote" }),
        el("button", { type: "button", class: "shell-subtab", "data-sub-panel": "skills", text: "Skills library" }),
        el("button", { type: "button", class: "shell-subtab", "data-sub-panel": "activity", text: "Activity" })
      ]);

      [filesBar, settingsBar].forEach(function (bar) {
        bar.addEventListener("click", function (ev) {
          var btn = ev.target.closest("button[data-sub-panel]");
          if (!btn) return;
          var targetPanel = btn.getAttribute("data-sub-panel");
          if (targetPanel) clickLegacyPanel(targetPanel);
        });
      });

      var approvalBanner = $("approval-banner");
      if (approvalBanner && approvalBanner.parentNode === mainEl) {
        approvalBanner.after(filesBar, settingsBar);
      } else {
        mainEl.prepend(filesBar, settingsBar);
      }

      // ==================== 4. Build Right Agent Side Panel ====================
      var panelAgentAvatar = el("div", { class: "shell-avatar shell-panel-av", id: "shell-panel-avatar", text: "A" });
      var panelAgentName = el("h2", { id: "shell-panel-agent-name", text: "Agent" });
      var panelAgentSub = el("div", { class: "shell-panel-head-sub", id: "shell-panel-agent-sub", text: "Ready · your agent" });
      var panelCloseBtn = el("button", {
        type: "button",
        class: "ghost shell-panel-close",
        "aria-label": "Close agent details",
        text: "×"
      });

      var sideTabDefs = [
        ["overview", "Overview"],
        ["access", "Access"],
        ["skills", "Skills"],
        ["files", "Files"],
        ["activity", "Activity"]
      ];
      var sideTabBtns = {};
      var sideTabBar = el("div", { class: "shell-panel-tabs", role: "tablist" });
      sideTabDefs.forEach(function (pair) {
        var b = el("button", {
          type: "button",
          class: "shell-panel-tab" + (pair[0] === "overview" ? " active" : ""),
          role: "tab",
          "data-side-tab": pair[0],
          text: pair[1]
        });
        sideTabBtns[pair[0]] = b;
        sideTabBar.appendChild(b);
      });

      // Overview pane sections matching preview a-home.png
      var overviewDesc = el("div", { class: "shell-kv-value", id: "shell-ov-desc", text: "No description set yet." });
      var ovEditLink = el("button", { type: "button", class: "shell-inline-link", text: "Edit" });
      var overviewAi = el("dd", { id: "shell-ov-ai", text: "—" });
      var overviewToolMode = el("dd", { id: "shell-ov-tool-mode", text: "—" });
      var ovAccessLink = el("button", { type: "button", class: "shell-inline-link", text: "Change" });

      var ovPrivSw = makeSwitchRow("Private agent (never sent online)", "shell-ov-private");
      var ovFeedSw = makeSwitchRow("Share Team chat", "shell-ov-feed");
      var ovFeedNote = el("div", { class: "shell-switch-note", id: "shell-ov-feed-note", hidden: true, text: "Off for private agents" });
      var ovFilesSw = makeSwitchRow("Share workspace files", "shell-ov-files");
      var ovAccStatus = el("div", { class: "shell-ov-status", id: "shell-ov-acc-status" });

      var ovFilesList = el("div", { class: "shell-compact-list", id: "shell-ov-files-list" }, [
        el("div", { class: "shell-compact-empty", text: "No files in this workspace yet." })
      ]);
      var ovAllFilesLink = el("button", { type: "button", class: "shell-inline-link", text: "All files" });

      var ovSkillsList = el("div", { class: "shell-compact-list", id: "shell-ov-skills-list" }, [
        el("div", { class: "shell-compact-empty", text: "No skills installed yet." })
      ]);
      var ovAllSkillsLink = el("button", { type: "button", class: "shell-inline-link", text: "All skills" });

      var advancedDetails = el("details", { id: "shell-agent-advanced" }, [
        el("summary", { text: "▸ Advanced · model, connection & instructions" })
      ]);

      var botForm = $("bot-form");
      var agentWordsWrap = $("agent-words-wrap");
      if (botForm) advancedDetails.appendChild(botForm);
      if (agentWordsWrap) advancedDetails.appendChild(agentWordsWrap);

      var ovClearBtn = el("button", { type: "button", class: "ghost", id: "shell-ov-clear", text: "Clear chat" });
      var ovShareBtn = el("button", { type: "button", class: "ghost", id: "shell-ov-share", text: "Save / send chat" });
      var ovDeleteBtn = el("button", { type: "button", class: "danger", id: "shell-ov-delete", text: "Delete agent" });

      var paneOverview = el("div", { class: "shell-panel-pane shell-overview-pane", "data-side-pane": "overview" }, [
        el("div", { class: "shell-ov-sec" }, [
          el("div", { class: "shell-ov-sec-head" }, [
            el("h4", { text: "What it's for" }),
            ovEditLink
          ]),
          overviewDesc
        ]),
        el("div", { class: "shell-ov-sec" }, [
          el("div", { class: "shell-ov-sec-head" }, [el("h4", { text: "AI it uses" })]),
          el("dl", { class: "shell-kv-dl" }, [
            el("dt", { text: "Choice" }),
            overviewAi
          ])
        ]),
        el("div", { class: "shell-ov-sec" }, [
          el("div", { class: "shell-ov-sec-head" }, [
            el("h4", { text: "Access" }),
            ovAccessLink
          ]),
          el("dl", { class: "shell-kv-dl" }, [
            el("dt", { text: "On this PC" }),
            overviewToolMode
          ]),
          el("div", { class: "shell-ov-switches" }, [
            ovPrivSw.row,
            ovFeedSw.row,
            ovFeedNote,
            ovFilesSw.row
          ]),
          ovAccStatus
        ]),
        el("div", { class: "shell-ov-sec" }, [
          el("div", { class: "shell-ov-sec-head" }, [
            el("h4", { text: "Files" }),
            ovAllFilesLink
          ]),
          ovFilesList
        ]),
        el("div", { class: "shell-ov-sec" }, [
          el("div", { class: "shell-ov-sec-head" }, [
            el("h4", { text: "Skills" }),
            ovAllSkillsLink
          ]),
          ovSkillsList
        ]),
        el("div", { class: "shell-ov-sec shell-ov-adv-sec" }, [advancedDetails]),
        el("div", { class: "shell-ov-sec shell-ov-footer-sec" }, [
          el("div", { class: "shell-panel-footer-actions" }, [ovClearBtn, ovShareBtn, ovDeleteBtn])
        ])
      ]);

      // Access pane
      var accToolMode = el("select", { id: "shell-acc-tool-mode" }, [
        el("option", { value: "off", text: "Chat only" }),
        el("option", { value: "read-only", text: "Can only read" }),
        el("option", { value: "ask", text: "Ask me before changes" }),
        el("option", { value: "auto", text: "Make changes without asking" })
      ]);
      var accPrivate = el("input", { type: "checkbox", id: "shell-acc-private" });
      var accFeed = el("input", { type: "checkbox", id: "shell-acc-feed" });
      var accFeedDesc = el("small", { id: "shell-acc-feed-note", text: "Include recent Team feed context in replies." });
      var accFeedRow = el("label", { class: "shell-access-toggle", id: "shell-acc-feed-row" }, [
        accFeed,
        el("div", null, [
          el("span", { text: "Share Team chat" }),
          accFeedDesc
        ])
      ]);
      var accFiles = el("input", { type: "checkbox", id: "shell-acc-files" });
      var accStatus = el("div", { class: "muted", id: "shell-acc-status", style: "font-size:12.5px" });
      var accEditBtn = el("button", { type: "button", class: "ghost", text: "Edit full settings" });

      var paneAccess = el("div", { class: "shell-panel-pane shell-padded-pane", "data-side-pane": "access", hidden: true }, [
        el("div", { class: "shell-access-stack" }, [
          el("div", { class: "shell-access-field" }, [
            el("label", { for: "shell-acc-tool-mode", text: "PC access" }),
            accToolMode
          ]),
          el("label", { class: "shell-access-toggle" }, [
            accPrivate,
            el("div", null, [
              el("span", { text: "Private (stays on this PC)" }),
              el("small", { text: "Messages stay on this PC and are never sent online." })
            ])
          ]),
          accFeedRow,
          el("label", { class: "shell-access-toggle" }, [
            accFiles,
            el("div", null, [
              el("span", { text: "Share workspace files" }),
              el("small", { text: "Include current workspace files context." })
            ])
          ]),
          accStatus,
          accEditBtn
        ])
      ]);

      // Skills pane
      var skillsListBox = el("div", { class: "shell-mini-list", id: "shell-side-skills" });
      var openSkillsLibBtn = el("button", { type: "button", class: "ghost", text: "Open Skills library" });
      var paneSkills = el("div", { class: "shell-panel-pane shell-padded-pane", "data-side-pane": "skills", hidden: true }, [
        skillsListBox,
        openSkillsLibBtn
      ]);

      // Files pane
      var filesListBox = el("div", { class: "shell-mini-list", id: "shell-side-files" });
      var openFilesViewBtn = el("button", { type: "button", class: "ghost", text: "Open Files & undo" });
      var paneFiles = el("div", { class: "shell-panel-pane shell-padded-pane", "data-side-pane": "files", hidden: true }, [
        filesListBox,
        openFilesViewBtn
      ]);

      // Activity pane
      var activityListBox = el("div", { class: "shell-mini-list", id: "shell-side-activity" });
      var openActivityBtn = el("button", { type: "button", class: "ghost", text: "Open full Live activity" });
      var paneActivity = el("div", { class: "shell-panel-pane shell-padded-pane", "data-side-pane": "activity", hidden: true }, [
        activityListBox,
        openActivityBtn
      ]);

      var sidePanes = {
        overview: paneOverview,
        access: paneAccess,
        skills: paneSkills,
        files: paneFiles,
        activity: paneActivity
      };

      var agentPanel = el("aside", { id: "shell-agent-panel", "aria-label": "Agent details" }, [
        el("div", { class: "shell-panel-head" }, [
          panelAgentAvatar,
          el("div", { class: "shell-panel-head-info" }, [
            panelAgentName,
            panelAgentSub
          ]),
          panelCloseBtn
        ]),
        sideTabBar,
        el("div", { class: "shell-panel-body" }, [
          paneOverview,
          paneAccess,
          paneSkills,
          paneFiles,
          paneActivity
        ])
      ]);

      // Mount shell layout around existing <main>
      var workspace = el("div", { id: "shell-workspace" });
      var shellMain = el("div", { id: "shell-main" }, [topbar, workspace]);
      layout.appendChild(sidebar);
      layout.appendChild(shellMain);
      workspace.appendChild(mainEl);
      workspace.appendChild(agentPanel);

      // ==================== 5. Prepare Chat Home (#bot-chat) ====================
      var botChat = $("bot-chat");
      var noAiGuide = el("div", { id: "shell-no-ai-guide", hidden: true }, [
        el("div", { class: "shell-no-ai-copy" }, [
          el("strong", { text: "No AI is set up on this PC yet" }),
          el("p", {
            text: "Connect a free cloud AI key or start Ollama on this PC so this agent can reply."
          })
        ]),
        el("button", {
          type: "button",
          class: "primary",
          text: "Open AI setup",
          onclick: function () {
            openAiSetup(null);
          }
        })
      ]);

      var botThreadEl = $("bot-thread");
      function tagThreadMessages() {
        if (!botThreadEl) return;
        Array.prototype.slice.call(botThreadEl.children).forEach(function (child) {
          if (child.tagName !== "ARTICLE") return;
          if (child.classList.contains("card")) {
            child.classList.remove("shell-msg-user", "shell-msg-agent");
            return;
          }
          var senderPill = child.querySelector(".pill");
          var senderText = senderPill ? (senderPill.textContent || "").trim() : "";
          var isUser = senderText === "You";
          child.classList.toggle("shell-msg-user", isUser);
          child.classList.toggle("shell-msg-agent", !isUser);
        });
      }

      if (botChat) {
        var legacyH1 = botChat.querySelector(":scope > h1");
        if (legacyH1) legacyH1.classList.add("shell-hidden-legacy");
        var botSelect = $("bot-select");
        if (botSelect && botSelect.parentElement) {
          botSelect.parentElement.classList.add("shell-hidden-legacy");
        }
        var botFrom = $("bot-from");
        if (botFrom) botFrom.classList.add("shell-hidden-legacy");
        var agentChoice = $("agent-choice");
        if (agentChoice) agentChoice.classList.add("shell-hidden-legacy");

        var chatCard = botThreadEl ? botThreadEl.closest(".card") : null;
        if (chatCard) {
          chatCard.classList.add("shell-chat-card");
          botChat.insertBefore(noAiGuide, chatCard);
        } else {
          botChat.prepend(noAiGuide);
        }
      }

      if (botThreadEl) {
        tagThreadMessages();
        if (window.MutationObserver) {
          new MutationObserver(function (mutations) {
            var relevant = mutations.some(function (m) {
              return Array.prototype.slice.call(m.addedNodes).some(function (n) {
                return n && n.nodeType === 1 && n.tagName === "ARTICLE" && !n.classList.contains("shell-inline-card");
              });
            });
            tagThreadMessages();
            if (relevant) scheduleSyncThreadFileCards();
          }).observe(botThreadEl, { childList: true });
        }
      }

      // ==================== 5b. Stage 2 Chat-Integrated Elements ====================
      // Safe File Viewer Modal (#shell-file-viewer-dialog)
      var fileViewerObjectUrl = null;
      var fileViewerTitle = el("h2", { id: "shell-fv-title", text: "File" });
      var fileViewerPath = el("div", { id: "shell-fv-path", class: "muted shell-fv-path" });
      var fileViewerBody = el("div", { id: "shell-fv-body", class: "shell-fv-body" });
      var fileViewerSaveBtn = el("button", { type: "button", class: "primary", text: "Save" });
      var fileViewerEditBtn = el("button", { type: "button", class: "ghost", text: "Open in Files & undo" });
      var fileViewerCloseBtn = el("button", { type: "button", class: "ghost", text: "Close" });
      var fileViewerCurrentPath = "";

      function cleanupFileViewerUrl() {
        if (fileViewerObjectUrl) {
          try { URL.revokeObjectURL(fileViewerObjectUrl); } catch (_) {}
          fileViewerObjectUrl = null;
        }
      }

      var fileViewerDialog = el("dialog", {
        id: "shell-file-viewer-dialog",
        "aria-label": "Workspace file viewer"
      }, [
        el("div", { class: "shell-modal-head" }, [
          el("div", { class: "shell-fv-head-meta" }, [fileViewerTitle, fileViewerPath]),
          el("button", {
            type: "button",
            class: "ghost shell-panel-close",
            "aria-label": "Close",
            text: "×",
            onclick: function () {
              cleanupFileViewerUrl();
              if (fileViewerDialog.open) fileViewerDialog.close();
            }
          })
        ]),
        fileViewerBody,
        el("div", { class: "shell-modal-foot" }, [fileViewerEditBtn, fileViewerSaveBtn, fileViewerCloseBtn])
      ]);
      fileViewerDialog.addEventListener("close", cleanupFileViewerUrl);
      fileViewerCloseBtn.addEventListener("click", function () {
        cleanupFileViewerUrl();
        if (fileViewerDialog.open) fileViewerDialog.close();
      });
      fileViewerEditBtn.addEventListener("click", function () {
        var target = fileViewerCurrentPath;
        cleanupFileViewerUrl();
        if (fileViewerDialog.open) fileViewerDialog.close();
        if (target) openFileByPath(target);
      });
      fileViewerSaveBtn.addEventListener("click", function () {
        if (fileViewerCurrentPath) downloadWorkspaceFile(fileViewerCurrentPath);
      });
      document.body.appendChild(fileViewerDialog);

      async function fetchVfsFileData(fpath) {
        var url = "/v1/vfs/file?session=" + encodeURIComponent(currentSessionId()) + "&path=" + encodeURIComponent(fpath);
        return await fetchJson(url);
      }

      function blobFromVfsData(fpath, data) {
        var mime = mimeForPath(fpath);
        if (data && data.encoding === "hex") {
          return new Blob([hexToBytes(data.content || "")], { type: mime });
        }
        return new Blob([String((data && data.content) || "")], { type: mime });
      }

      // The page CSP allows data: (not blob:) for images and media, so previews use data: URLs.
      function dataUrlFromVfsData(fpath, data) {
        var mime = mimeForPath(fpath).split(";")[0];
        var bytes;
        if (data && data.encoding === "hex") {
          bytes = hexToBytes(data.content || "");
        } else {
          bytes = new TextEncoder().encode(String((data && data.content) || ""));
        }
        var bin = "";
        for (var i = 0; i < bytes.length; i += 0x8000) {
          bin += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
        }
        return "data:" + mime + ";base64," + btoa(bin);
      }

      function isVideoPath(fpath) {
        return /\.(mp4|webm|mov|m4v)$/i.test(String(fpath || ""));
      }

      async function downloadWorkspaceFile(fpath) {
        try {
          var data = await fetchVfsFileData(fpath);
          var url = dataUrlFromVfsData(fpath, data);
          var a = document.createElement("a");
          a.href = url;
          a.download = String(fpath).split("/").pop() || "file";
          document.body.appendChild(a);
          a.click();
          document.body.removeChild(a);
          setTimeout(function () {
            try { URL.revokeObjectURL(url); } catch (_) {}
          }, 1500);
          showToast("Saved " + a.download);
        } catch (err) {
          showToast((err && err.message) ? err.message : "Could not save file");
        }
      }

      async function openFileViewer(fpath) {
        fileViewerCurrentPath = fpath;
        var base = String(fpath).split("/").pop() || fpath;
        fileViewerTitle.textContent = base;
        fileViewerPath.textContent = fpath;
        cleanupFileViewerUrl();
        fileViewerBody.replaceChildren(el("div", { class: "muted", text: "Loading file…" }));
        try {
          if (!fileViewerDialog.open) fileViewerDialog.showModal();
        } catch (_) {}
        try {
          var data = await fetchVfsFileData(fpath);
          fileViewerBody.replaceChildren();
          if (isImagePath(fpath)) {
            fileViewerBody.appendChild(
              el("img", { class: "shell-fv-image", src: dataUrlFromVfsData(fpath, data), alt: base })
            );
          } else if (isVideoPath(fpath)) {
            fileViewerBody.appendChild(
              el("video", { class: "shell-fv-video", src: dataUrlFromVfsData(fpath, data), controls: true, preload: "metadata", playsinline: true })
            );
          } else if (data && data.encoding === "utf8") {
            fileViewerBody.appendChild(
              el("pre", { class: "shell-fv-pre", text: data.content || "" })
            );
          } else {
            fileViewerBody.appendChild(
              el("p", {
                class: "muted",
                text: "Binary file (" + (data && data.bytes ? data.bytes + " bytes" : "unknown size") + "). Click Save to download it to your computer."
              })
            );
          }
        } catch (err) {
          fileViewerBody.replaceChildren(
            el("p", { class: "shell-fv-err", text: (err && err.message) ? err.message : "Could not load file." })
          );
        }
      }

      function createFileCard(fpath, opts) {
        var o = opts || {};
        var base = String(fpath).split("/").pop() || fpath;
        var openBtn = el("button", {
          type: "button",
          class: "ghost shell-file-btn",
          text: "Open",
          onclick: function () { openFileViewer(fpath); }
        });
        var saveBtn = el("button", {
          type: "button",
          class: "ghost shell-file-btn",
          text: "Save",
          onclick: function () { downloadWorkspaceFile(fpath); }
        });
        var card = el("div", { class: "shell-file-card", "data-file-path": fpath }, [
          el("div", { class: "shell-file-card-info" }, [
            el("span", { class: "shell-file-card-icon", "aria-hidden": "true", text: isImagePath(fpath) ? "▣" : "📄" }),
            el("div", { class: "shell-file-card-meta" }, [
              el("div", { class: "shell-file-card-name", text: base }),
              el("div", { class: "shell-file-card-path", text: fpath })
            ])
          ]),
          el("div", { class: "shell-file-card-actions" }, [openBtn, saveBtn])
        ]);
        if (o.previewImage && (isImagePath(fpath) || isVideoPath(fpath))) {
          var previewWrap = el("div", { class: "shell-file-card-preview" });
          card.prepend(previewWrap);
          fetchVfsFileData(fpath).then(function (data) {
            var url = dataUrlFromVfsData(fpath, data);
            if (isVideoPath(fpath)) {
              previewWrap.replaceChildren(el("video", { src: url, controls: true, preload: "metadata", playsinline: true, class: "shell-media-preview-video" }));
              return;
            }
            var img = el("img", { src: url, alt: base, class: "shell-media-preview-img" });
            img.addEventListener("click", function () { openFileViewer(fpath); });
            previewWrap.replaceChildren(img);
          }).catch(function () {});
        }
        return card;
      }

      function rememberAgentFiles(agentId, paths) {
        if (!agentId || !Array.isArray(paths) || !paths.length) return false;
        var list = shellState.agentFiles[agentId] || [];
        var changed = false;
        paths.forEach(function (p) {
          var clean = cleanWorkspacePath(p);
          if (clean && list.indexOf(clean) === -1) {
            list.push(clean);
            changed = true;
          }
        });
        shellState.agentFiles[agentId] = list;
        return changed;
      }

      var threadFileSyncTimer = null;
      function scheduleSyncThreadFileCards() {
        clearTimeout(threadFileSyncTimer);
        threadFileSyncTimer = setTimeout(syncThreadFileCards, 120);
      }

      async function syncThreadFileCards() {
        if (!botThreadEl) return;
        var a = activeAgentObj();
        if (!a) return;
        var agentId = a.id;
        try {
          var history = await fetchJson("/api/agents/" + encodeURIComponent(agentId) + "/messages");
          if (!Array.isArray(history)) return;
          if (!activeAgentObj() || activeAgentObj().id !== agentId) return;

          var allAgentPaths = [];
          var articles = Array.prototype.slice.call(botThreadEl.children).filter(function (node) {
            return (
              node.tagName === "ARTICLE" &&
              !node.classList.contains("card") &&
              !node.classList.contains("shell-inline-card")
            );
          });

          history.forEach(function (msg, idx) {
            if (!msg || msg.role !== "assistant") return;
            var msgFiles = [];
            if (Array.isArray(msg.files)) {
              msg.files.forEach(function (p) {
                var c = cleanWorkspacePath(p);
                if (c && msgFiles.indexOf(c) === -1) msgFiles.push(c);
              });
            }
            extractFilesFromToolSteps(msg.tool_steps).forEach(function (p) {
              if (msgFiles.indexOf(p) === -1) msgFiles.push(p);
            });
            msgFiles.forEach(function (p) {
              if (allAgentPaths.indexOf(p) === -1) allAgentPaths.push(p);
            });
            if (!msgFiles.length) return;
            var art = articles[idx];
            if (!art) return;
            var key = msgFiles.join("|");
            if (art.dataset.shellFilesKey === key) return;
            art.dataset.shellFilesKey = key;
            var existing = art.querySelector(".shell-file-cards");
            if (existing) existing.remove();
            var wrap = el("div", { class: "shell-file-cards" });
            msgFiles.forEach(function (fp) {
              wrap.appendChild(createFileCard(fp, { previewImage: isImagePath(fp) || isVideoPath(fp) }));
            });
            art.appendChild(wrap);
          });

          var changed = rememberAgentFiles(agentId, allAgentPaths);
          if (changed) {
            loadOverviewCompactLists();
            if (shellState.activeSideTab === "files") loadSideFiles();
          }
          restoreMediaCards();
        } catch (_) {}
      }

      // Inline approvals container & chat dock inside #bot-chat above composer
      var inlineApprovalsEl = el("div", { id: "shell-inline-approvals", hidden: true });
      var chatDockEl = el("div", { id: "shell-chat-dock", hidden: true });
      var botSendForm = $("bot-send");
      var botStatusEl = $("bot-status");
      var botInputEl = $("bot-input");
      var botSubmitBtn = $("bot-submit");

      if (botSendForm && botSendForm.parentNode) {
        var insertAnchor = (botStatusEl && botStatusEl.parentNode === botSendForm.parentNode)
          ? botStatusEl
          : botSendForm;
        botSendForm.parentNode.insertBefore(inlineApprovalsEl, insertAnchor);
        botSendForm.parentNode.insertBefore(chatDockEl, insertAnchor);
      }

      // Single compact '+' composer menu beside #bot-input
      var attachFileInput = el("input", {
        type: "file",
        id: "shell-attach-file-input",
        hidden: true
      });
      var composerMenuBtn = el("button", {
        type: "button",
        id: "shell-composer-menu-btn",
        class: "ghost shell-composer-plus",
        "aria-label": "More chat actions",
        "aria-haspopup": "menu",
        "aria-expanded": "false",
        title: "Attach file, run a skill, make media, or rented GPU job",
        text: "+"
      });
      var menuItemAttach = el("button", {
        type: "button",
        class: "shell-menu-item",
        role: "menuitem",
        "data-composer-action": "attach",
        text: "Attach file"
      });
      var menuItemSkill = el("button", {
        type: "button",
        class: "shell-menu-item",
        role: "menuitem",
        "data-composer-action": "skill",
        text: "Run a skill"
      });
      var menuItemImage = el("button", {
        type: "button",
        class: "shell-menu-item",
        role: "menuitem",
        "data-composer-action": "image",
        text: "Make image"
      });
      var menuItemVideo = el("button", {
        type: "button",
        class: "shell-menu-item",
        role: "menuitem",
        "data-composer-action": "video",
        text: "Make video"
      });
      var menuItemGpu = el("button", {
        type: "button",
        class: "shell-menu-item",
        role: "menuitem",
        "data-composer-action": "gpu",
        text: "Rented GPU job"
      });
      var composerMenu = el("div", {
        id: "shell-composer-menu",
        role: "menu",
        hidden: true
      }, [menuItemAttach, menuItemSkill, menuItemImage, menuItemVideo, menuItemGpu]);

      var composerMenuWrap = el("div", { class: "shell-composer-menu-wrap" }, [
        composerMenuBtn,
        composerMenu,
        attachFileInput
      ]);
      if (botSendForm && botInputEl) {
        botSendForm.insertBefore(composerMenuWrap, botInputEl);
      }

      function syncComposerMenuState() {
        var priv = isAgentPrivate(activeAgentObj());
        menuItemGpu.classList.toggle("is-disabled", priv);
        menuItemGpu.setAttribute("aria-disabled", String(priv));
        menuItemGpu.title = priv
          ? "Rented GPU jobs leave this PC and are blocked for private agents."
          : "Rent a GPU on Modal for one approved job";
        if (priv && shellState.dockMode === "gpu") {
          closeChatDock();
        }
      }

      function closeComposerMenu() {
        composerMenu.hidden = true;
        composerMenuBtn.setAttribute("aria-expanded", "false");
      }

      function closeChatDock() {
        shellState.dockMode = null;
        chatDockEl.hidden = true;
        chatDockEl.replaceChildren();
      }

      composerMenuBtn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        syncComposerMenuState();
        var nextOpen = composerMenu.hidden;
        composerMenu.hidden = !nextOpen;
        composerMenuBtn.setAttribute("aria-expanded", String(nextOpen));
      });

      document.addEventListener("click", function (ev) {
        if (!composerMenu.hidden && !composerMenuWrap.contains(ev.target)) {
          closeComposerMenu();
        }
      });
      document.addEventListener("keydown", function (ev) {
        if (ev.key === "Escape" && !composerMenu.hidden) {
          closeComposerMenu();
          try { composerMenuBtn.focus(); } catch (_) {}
        }
      });

      function appendSyntheticThreadCard(cls, children) {
        if (!botThreadEl) return null;
        var card = el("article", { class: "shell-inline-card " + cls }, children);
        botThreadEl.appendChild(card);
        botThreadEl.scrollTop = botThreadEl.scrollHeight;
        return card;
      }

      // ---- Stage 2 Feature 4a: Attach file to workspace ----
      menuItemAttach.addEventListener("click", function () {
        closeComposerMenu();
        attachFileInput.value = "";
        attachFileInput.click();
      });

      attachFileInput.addEventListener("change", async function () {
        var file = attachFileInput.files && attachFileInput.files[0];
        if (!file) return;
        var safeName = String(file.name || "attached-file.txt")
          .replace(/[/\\]+/g, "_")
          .replace(/^\.+/, "")
          .trim() || "attached-file.txt";
        if (botStatusEl) botStatusEl.textContent = "Uploading " + safeName + "…";
        try {
          var buf = new Uint8Array(await file.arrayBuffer());
          var content;
          var isBinary = false;
          try {
            content = new TextDecoder("utf-8", { fatal: true }).decode(buf);
          } catch (_) {
            isBinary = true;
          }
          if (isBinary) {
            throw new Error("Only text files can be attached right now (" + safeName + " is not a text file). Nothing was attached.");
          }
          await fetchJson("/v1/vfs/file", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
              session: currentSessionId(),
              path: safeName,
              content: content
            })
          });
          var attachAgent = activeAgentObj();
          if (attachAgent) {
            shellState.attachedForAgent = shellState.attachedForAgent || {};
            var arr = shellState.attachedForAgent[attachAgent.id] || [];
            arr.push({ path: safeName, text: content.length <= 6000 ? content : content.slice(0, 6000) + "\n[truncated]" });
            shellState.attachedForAgent[attachAgent.id] = arr;
          }
          var a = activeAgentObj();
          if (a) rememberAgentFiles(a.id, [safeName]);
          if (attachAgent) {
            renderPendingChatAttachments();
          } else {
            appendSyntheticThreadCard("shell-msg-user shell-attach-card", [
              el("span", { class: "pill", text: "Attached file" }),
              createFileCard(safeName, { previewImage: false })
            ]);
          }
          showToast("Attached " + safeName);
          if (botStatusEl) botStatusEl.textContent = "";
          loadOverviewCompactLists();
          if (shellState.activeSideTab === "files") loadSideFiles();
        } catch (err) {
          var msg = (err && err.message) ? err.message : "Could not attach file.";
          if (botStatusEl) botStatusEl.textContent = msg;
          showToast(msg);
        } finally {
          attachFileInput.value = "";
        }
      });

      // ---- Stage 2 Feature 4b: Run a skill from chat ----
      function describeSkillStep(step) {
        var out = step && step.output && typeof step.output === "object" ? step.output : {};
        var action = String(step && step.action || "");
        var id = String(step && step.id || "");
        var target = id ? (id.toLowerCase() === "comfyui" ? "ComfyUI" : formatSkillName(id)) : "";
        var ok = step && step.ok !== false;
        if (action === "http_fetch" || action === "http_get" || action === "http_request") {
          var status = Number(out.status || 0);
          if (ok && (!status || (status >= 200 && status < 400))) {
            return (target || "The online service") + " responded";
          }
          return (target || "The online service") + " did not respond successfully";
        }
        if (action === "vfs_write" || action === "write_file") {
          var path = String(out.path || "");
          var file = path ? path.split("/").pop() : "a file";
          return ok ? "Saved " + file : "Couldn't save " + file;
        }
        if (action === "vfs_read" || action === "read_file") {
          var readPath = String(out.path || "");
          var readFile = readPath ? readPath.split("/").pop() : "a file";
          return ok ? "Read " + readFile : "Couldn't read " + readFile;
        }
        if (action === "vfs_list") return ok ? "Listed workspace files" : "Couldn't list workspace files";
        var label = target || (action ? action.replace(/_/g, " ") : "step");
        return ok ? "Completed " + label : "Couldn't complete " + label;
      }

      async function runSkillFromChat(slug, vars) {
        var friendly = formatSkillName(slug);
        var statusPill = el("span", { class: "pill warn", text: "Running…" });
        var outputEl = el("div", { class: "shell-skill-summary", text: "Running " + friendly + "…" });
        var rawDetails = el("pre", { class: "chat-raw-details" });
        var details = el("details", { class: "shell-skill-details", hidden: true }, [
          el("summary", { text: "Details" }), rawDetails
        ]);
        appendSyntheticThreadCard("shell-msg-agent shell-skill-result-card", [
          el("div", { class: "shell-inline-card-head" }, [
            el("strong", { text: "Skill · " + friendly }),
            statusPill
          ]),
          outputEl,
          details
        ]);
        function showRaw(value) {
          if (value === undefined || value === null || value === "") return;
          rawDetails.textContent = typeof value === "string" ? value : JSON.stringify(value, null, 2);
          details.hidden = false;
        }
        try {
          var body = JSON.stringify({ session: currentSessionId(), vars: vars || {} });
          var opts = {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: body
          };
          var res = await fetch("/v1/skills/" + encodeURIComponent(slug) + "/run", opts);
          if (res.status === 404) {
            res = await fetch("/api/skills/" + encodeURIComponent(slug) + "/run", opts);
          }
          var txt = await res.text();
          var data = {};
          try { data = txt ? JSON.parse(txt) : {}; } catch (_) { data = { error: txt }; }
          showRaw(data && data.result !== undefined ? data.result : data);
          if (!res.ok) {
            throw new Error(data && data.error ? (typeof data.error === "string" ? data.error : "The skill returned an error.") : ("The skill could not run (HTTP " + res.status + ")."));
          }
          var ok = data.ok !== false && !(data.result && data.result.ok === false);
          statusPill.className = ok ? "pill" : "pill bad";
          statusPill.textContent = ok ? "Done" : "Failed";
          var resultObj = data.result !== undefined ? data.result : data;
          outputEl.replaceChildren();
          var parsedText = null;
          if (typeof resultObj === "string") {
            try { parsedText = JSON.parse(resultObj); } catch (_) {}
          }
          if (typeof resultObj === "string" && (parsedText === null || typeof parsedText !== "object")) {
            outputEl.appendChild(el("p", { text: resultObj || (ok ? friendly + " finished." : friendly + " failed.") }));
          } else {
            var result = parsedText && typeof parsedText === "object" ? parsedText : (resultObj || {});
            var steps = Array.isArray(result.steps) ? result.steps : [];
            var headline;
            if (typeof result.message === "string" && result.message.trim() && !/^[\s]*[\[{]/.test(result.message)) {
              headline = result.message;
            } else if (result.dry_run) {
              headline = ok ? friendly + " test run finished. Nothing was changed." : friendly + " test run failed.";
            } else if (ok) {
              headline = friendly + " finished" + (steps.length ? ". All " + steps.length + (steps.length === 1 ? " step" : " steps") + " completed." : ".");
            } else {
              var failed = steps.filter(function (st) { return st && st.ok === false; }).length;
              headline = friendly + " didn't finish" + (failed ? ". " + failed + " of " + steps.length + " steps failed." : ".");
            }
            outputEl.appendChild(el("p", { text: headline }));
            if (steps.length) {
              outputEl.appendChild(el("ul", { class: "shell-skill-steps" }, steps.map(function (st) {
                return el("li", { text: describeSkillStep(st || {}) });
              })));
            } else if (Array.isArray(result.artifacts) && result.artifacts.length) {
              outputEl.appendChild(el("p", { text: "Saved " + result.artifacts.map(function (f) { return String(f).split("/").pop(); }).join(", ") + "." }));
            }
            if (result.rolled_back) outputEl.appendChild(el("p", { text: "Changes made by this skill were undone." }));
          }
          loadOverviewCompactLists();
          if (shellState.activeSideTab === "files") loadSideFiles();
        } catch (err) {
          statusPill.className = "pill bad";
          statusPill.textContent = "Failed";
          var errorText = err && err.message ? String(err.message) : "Could not run skill.";
          if (/^\s*[\[{<]/.test(errorText)) {
            showRaw(errorText);
            errorText = "Could not run " + friendly + ".";
          }
          outputEl.textContent = errorText;
        }
        if (botThreadEl) botThreadEl.scrollTop = botThreadEl.scrollHeight;
      }

      async function openSkillPickerDock() {
        shellState.dockMode = "skill";
        chatDockEl.hidden = false;
        var listWrap = el("div", { class: "shell-dock-skill-list" }, [
          el("div", { class: "muted", text: "Loading skills…" })
        ]);
        var head = el("div", { class: "shell-dock-head" }, [
          el("strong", { text: "Run a skill" }),
          el("button", { type: "button", class: "ghost shell-dock-close", text: "×", "aria-label": "Close", onclick: closeChatDock })
        ]);
        chatDockEl.replaceChildren(el("div", { class: "shell-dock-card" }, [head, listWrap]));
        try {
          var data = await fetchFirstOk(["/v1/skills", "/api/skills"]);
          var list = (data && Array.isArray(data.skills)) ? data.skills : (Array.isArray(data) ? data : []);
          listWrap.replaceChildren();
          if (!list.length) {
            listWrap.appendChild(el("div", { class: "muted", text: "No skills installed yet." }));
            return;
          }
          list.forEach(function (sk) {
            var slug = sk.name || String(sk);
            var friendly = formatSkillName(slug);
            var desc = sk.description || "";
            var inputsSpec = (sk && sk.inputs && typeof sk.inputs === "object") ? sk.inputs : {};
            var inputKeys = Object.keys(inputsSpec);
            var rowBtn = el("button", {
              type: "button",
              class: "primary shell-dock-run-btn",
              text: "Run",
              onclick: function () {
                if (!inputKeys.length) {
                  closeChatDock();
                  runSkillFromChat(slug, {});
                  return;
                }
                // Show compact input fields for this skill before running
                var fields = {};
                var formChildren = [
                  el("div", { class: "shell-dock-subhead", text: friendly })
                ];
                inputKeys.forEach(function (k) {
                  var inp = el("input", {
                    type: "text",
                    placeholder: (inputsSpec[k] && inputsSpec[k].description) || k,
                    value: (inputsSpec[k] && inputsSpec[k].default != null) ? String(inputsSpec[k].default) : ""
                  });
                  fields[k] = inp;
                  formChildren.push(
                    el("label", { class: "shell-dock-field" }, [
                      el("span", { text: formatSkillName(k) }),
                      inp
                    ])
                  );
                });
                var runNowBtn = el("button", {
                  type: "button",
                  class: "primary",
                  text: "Run " + friendly,
                  onclick: function () {
                    var vars = {};
                    Object.keys(fields).forEach(function (k) {
                      vars[k] = fields[k].value;
                    });
                    closeChatDock();
                    runSkillFromChat(slug, vars);
                  }
                });
                var backBtn = el("button", {
                  type: "button",
                  class: "ghost",
                  text: "Back",
                  onclick: openSkillPickerDock
                });
                formChildren.push(el("div", { class: "shell-dock-actions" }, [runNowBtn, backBtn]));
                listWrap.replaceChildren(el("div", { class: "shell-dock-form" }, formChildren));
              }
            });
            listWrap.appendChild(
              el("div", { class: "shell-dock-skill-row" }, [
                el("div", { class: "shell-dock-skill-meta" }, [
                  el("div", { class: "shell-dock-skill-name", text: friendly }),
                  desc ? el("div", { class: "shell-dock-skill-desc", text: desc }) : null
                ]),
                rowBtn
              ])
            );
          });
        } catch (err) {
          listWrap.replaceChildren(
            el("div", { class: "muted", text: (err && err.message) ? err.message : "Could not load skills." })
          );
        }
      }

      menuItemSkill.addEventListener("click", function () {
        closeComposerMenu();
        openSkillPickerDock();
      });

      // ---- Stage 2 Feature 3: Make image / Make video from chat ----
      function openMediaDock(category, prefillPrompt) {
        var isVideo = category === "video";
        shellState.dockMode = category;
        chatDockEl.hidden = false;
        var promptInput = el("input", {
          type: "text",
          id: "shell-media-prompt",
          placeholder: isVideo ? "Describe the video to generate…" : "Describe the image to generate…",
          value: prefillPrompt || ""
        });
        var submitBtn = el("button", {
          type: "submit",
          class: "primary",
          text: isVideo ? "Make video" : "Make image"
        });
        var cancelBtn = el("button", {
          type: "button",
          class: "ghost",
          text: "Cancel",
          onclick: closeChatDock
        });
        var form = el("form", { class: "shell-dock-media-form" }, [
          promptInput,
          submitBtn,
          cancelBtn
        ]);
        form.addEventListener("submit", function (ev) {
          ev.preventDefault();
          var p = promptInput.value.trim();
          if (!p) {
            promptInput.focus();
            return;
          }
          closeChatDock();
          startMediaGeneration(category, p);
        });
        chatDockEl.replaceChildren(
          el("div", { class: "shell-dock-card" }, [
            el("div", { class: "shell-dock-head" }, [
              el("strong", { text: isVideo ? "Make a video on this PC" : "Make an image on this PC" }),
              el("button", { type: "button", class: "ghost shell-dock-close", text: "×", "aria-label": "Close", onclick: closeChatDock })
            ]),
            form
          ])
        );
        try { promptInput.focus(); } catch (_) {}
      }

      function stopMediaPoll() {
        if (shellState.activeMediaPoll) {
          clearInterval(shellState.activeMediaPoll);
          shellState.activeMediaPoll = null;
        }
      }

      function readMediaCards() {
        try { return JSON.parse(localStorage.getItem("shell-media-cards") || "[]") || []; } catch (_) { return []; }
      }
      function rememberMediaCard(agentId, rec) {
        if (!agentId) return;
        var list = readMediaCards();
        rec.agentId = agentId;
        rec.at = Date.now();
        list.push(rec);
        if (list.length > 60) list = list.slice(-60);
        try { localStorage.setItem("shell-media-cards", JSON.stringify(list)); } catch (_) {}
      }
      function savedCustomWorkflows() {
        try { return JSON.parse(localStorage.getItem("shell-custom-workflows") || "[]") || []; } catch (_) { return []; }
      }

      // Re-draw finished/cancelled media cards for this agent after reload or agent switch.
      function restoreMediaCards() {
        if (!botThreadEl || shellState.panel !== "bot-chat") return;
        var a = activeAgentObj();
        if (!a) return;
        Array.prototype.slice.call(botThreadEl.querySelectorAll(".shell-media-restored")).forEach(function (n) { n.remove(); });
        var live = botThreadEl.querySelectorAll(".shell-media-card:not(.shell-media-restored)").length;
        if (live) return;
        readMediaCards().filter(function (r) { return r.agentId === a.id; }).forEach(function (r) {
          var isVideo = r.category === "video";
          var pill = el("span", { class: r.status === "completed" ? "pill" : (r.status === "failed" ? "pill bad" : "pill off"),
            text: r.status === "completed" ? "Done" : (r.status === "failed" ? "Failed" : "Cancelled") });
          var line = el("p", { class: "shell-media-status-text", text: r.status === "completed" ? (r.workspace_path ? "Saved to " + r.workspace_path : "Generation finished.") : (r.status === "failed" ? (r.error || "Generation failed.") : "Cancelled.") });
          var kids = [
            el("div", { class: "shell-inline-card-head" }, [el("strong", { text: isVideo ? "Video on this PC" : "Image on this PC" }), pill]),
            el("p", { class: "muted", text: (isVideo ? "Make video: " : "Make image: ") + (r.prompt || "") }),
            line
          ];
          if (r.status === "completed" && r.workspace_path) {
            kids.push(createFileCard(r.workspace_path, { previewImage: isImagePath(r.workspace_path) || isVideoPath(r.workspace_path) }));
          }
          botThreadEl.appendChild(el("article", { class: "shell-inline-card shell-msg-agent shell-media-card shell-media-restored" }, kids));
        });
      }

      async function startMediaGeneration(category, promptText) {
        var isVideo = category === "video";
        var label = isVideo ? "Make video" : "Make image";
        var a = activeAgentObj();

        appendSyntheticThreadCard("shell-msg-user shell-media-ask-card", [
          el("span", { class: "pill", text: "You" }),
          el("p", { text: label + ": " + promptText })
        ]);

        var statusPill = el("span", { class: "pill warn", text: "Starting…" });
        var statusLine = el("p", { class: "shell-media-status-text", text: "Starting local " + category + " generation…" });
        var actionsRow = el("div", { class: "shell-media-actions" });
        var resultSlot = el("div", { class: "shell-media-result" });
        var cancelBtn = el("button", {
          type: "button",
          class: "ghost",
          text: "Cancel",
          onclick: async function () {
            cancelBtn.disabled = true;
            statusLine.textContent = "Cancelling…";
            var cancelRes = null;
            try {
              cancelRes = await fetchJson("/api/local-models/media/cancel", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({})
              });
            } catch (err) {
              cancelBtn.disabled = false;
              statusLine.textContent = "Could not cancel: " + ((err && err.message) || "request failed") + ". The job may still be running.";
              return;
            }
            var cj = (cancelRes && cancelRes.job) || {};
            if (cancelRes && cancelRes.cancelled) {
              stopMediaPoll();
              statusPill.className = "pill off";
              statusPill.textContent = "Cancelled";
              statusLine.textContent = "Cancelled.";
              actionsRow.replaceChildren();
              rememberMediaCard(a && a.id, { category: category, prompt: promptText, status: "cancelled" });
            } else if (cj.status === "completed") {
              showCompleted(cj);
            } else if (cj.status === "failed") {
              showFailed(cj.error || "Generation failed before it could be cancelled.");
            } else {
              cancelBtn.disabled = false;
              statusLine.textContent = "Nothing was cancelled. The job may have already finished.";
            }
          }
        });
        actionsRow.appendChild(cancelBtn);

        var mediaCardEl = appendSyntheticThreadCard("shell-msg-agent shell-media-card", [
          el("div", { class: "shell-inline-card-head" }, [
            el("strong", { text: isVideo ? "Video on this PC" : "Image on this PC" }),
            statusPill
          ]),
          statusLine,
          resultSlot,
          actionsRow
        ]);

        function showSetupFallback(errText) {
          stopMediaPoll();
          statusPill.className = "pill bad";
          statusPill.textContent = "Setup needed";
          statusLine.textContent = errText || "Local media generation is not ready on this PC yet.";
          var setupBtn = el("button", {
            type: "button",
            class: "primary",
            text: "Set up in This PC",
            onclick: function () { openAiSetup("pc"); }
          });
          actionsRow.replaceChildren(setupBtn);
        }

        function showFailed(errText) {
          stopMediaPoll();
          statusPill.className = "pill bad";
          statusPill.textContent = "Failed";
          statusLine.textContent = errText || "Generation failed.";
          actionsRow.replaceChildren();
          rememberMediaCard(a && a.id, { category: category, prompt: promptText, status: "failed", error: statusLine.textContent });
        }

        function showCompleted(job) {
          stopMediaPoll();
          var wsPath = job && job.workspace_path;
          rememberMediaCard(a && a.id, { category: category, prompt: promptText, status: "completed", workspace_path: wsPath || "" });
          statusPill.className = "pill";
          statusPill.textContent = "Done";
          statusLine.textContent = wsPath ? ("Saved to " + wsPath) : "Generation finished.";
          actionsRow.replaceChildren();
          resultSlot.replaceChildren();
          if (wsPath) {
            if (a) rememberAgentFiles(a.id, [wsPath]);
            resultSlot.appendChild(createFileCard(wsPath, { previewImage: !isVideo && isImagePath(wsPath) }));
            loadOverviewCompactLists();
            if (shellState.activeSideTab === "files") loadSideFiles();
          }
        }

        try {
          async function postGenerate(extra) {
            var payload = {
              category: category,
              prompt: promptText,
              session: currentSessionId(),
              private: isAgentPrivate(a)
            };
            if (extra) Object.keys(extra).forEach(function (k) { payload[k] = extra[k]; });
            var r0 = await fetch("/api/local-models/media/generate", {
              method: "POST",
              headers: { "Content-Type": "application/json" },
              body: JSON.stringify(payload)
            });
            var t0 = await r0.text();
            var d0 = {};
            try { d0 = t0 ? JSON.parse(t0) : {}; } catch (_) { d0 = { error: t0 }; }
            return { res: r0, data: d0 };
          }
          var first = await postGenerate(null);
          var res = first.res;
          var data = first.data;
          // No catalog model available: fall back to a custom workflow saved in This PC for this category.
          if ((!res.ok || data.ok === false) && ["unsupported_hardware", "model_not_installed", "cloud_media_unavailable", "blocked_privacy"].indexOf(data.status) !== -1) {
            var custom = savedCustomWorkflows().filter(function (w) { return w && w.category === category; }).pop();
            if (custom) {
              statusLine.textContent = "Using your custom workflow " + custom.name + "…";
              var second = await postGenerate({ custom_workflow: custom.name });
              res = second.res;
              data = second.data;
            }
          }
          if (!res.ok || data.ok === false) {
            showSetupFallback(data.error || data.message || ("HTTP " + res.status));
            return;
          }
          var initialJob = data.job || data;
          if (initialJob && initialJob.status === "completed") {
            showCompleted(initialJob);
            return;
          }
          var targetJobId = (initialJob && initialJob.job_id) || data.job_id || "";
          statusPill.textContent = (initialJob && initialJob.status) || "Running";
          statusLine.textContent = (initialJob && initialJob.phase) || "Generating on this PC…";

          stopMediaPoll();
          shellState.activeMediaPoll = setInterval(async function () {
            try {
              var st = await fetchJson("/api/local-models/media/status");
              if (!st) return;
              if (targetJobId && st.job_id && st.job_id !== targetJobId) {
                stopMediaPoll();
                return;
              }
              if (st.status === "completed") {
                showCompleted(st);
              } else if (st.status === "cancelled") {
                stopMediaPoll();
                statusPill.className = "pill off";
                statusPill.textContent = "Cancelled";
                statusLine.textContent = "Cancelled.";
                actionsRow.replaceChildren();
              } else if (st.status === "failed" || st.status === "error") {
                showFailed(st.error || "Local media generation failed.");
              } else if (st.status === "idle") {
                stopMediaPoll();
                if (st.workspace_path) {
                  showCompleted(st);
                } else {
                  statusPill.className = "pill off";
                  statusPill.textContent = "Stopped";
                  actionsRow.replaceChildren();
                }
              } else {
                statusPill.textContent = st.status || "Running";
                statusLine.textContent = st.phase || "Generating on this PC…";
              }
            } catch (_) {}
          }, 1500);
        } catch (err) {
          showSetupFallback((err && err.message) ? err.message : "Could not start local media generation.");
        }
      }

      menuItemImage.addEventListener("click", function () {
        closeComposerMenu();
        openMediaDock("image", "");
      });
      menuItemVideo.addEventListener("click", function () {
        closeComposerMenu();
        openMediaDock("video", "");
      });

      // ---- Stage 2 Feature 5: Rented GPU job from chat ----
      function readFileAsDataUrl(file) {
        return new Promise(function (resolve, reject) {
          if (!file) return resolve("");
          var r = new FileReader();
          r.onload = function () { resolve(String(r.result || "")); };
          r.onerror = function () { reject(new Error("Could not read image file.")); };
          r.readAsDataURL(file);
        });
      }

      function openRentedGpuDock() {
        var a = activeAgentObj();
        if (isAgentPrivate(a)) {
          var notice = "Rented GPU jobs leave this PC and are blocked for private agents.";
          if (botStatusEl) botStatusEl.textContent = notice;
          showToast(notice);
          return;
        }
        shellState.dockMode = "gpu";
        chatDockEl.hidden = false;

        var selectedKind = "chat";
        var activeApprovalId = null;

        var btnKindChat = el("button", { type: "button", class: "shell-gpu-tab on", text: "Big-model chat" });
        var btnKind3d = el("button", { type: "button", class: "shell-gpu-tab", text: "Picture to 3D" });
        var promptArea = el("textarea", {
          id: "shell-chat-gpu-prompt",
          rows: "2",
          placeholder: "Enter your message for the rented GPU…"
        });
        var imageInput = el("input", {
          type: "file",
          id: "shell-chat-gpu-image",
          accept: "image/png,image/jpeg,image/webp"
        });
        var chatWrap = el("div", { class: "shell-dock-field" }, [
          el("span", { text: "Message" }),
          promptArea
        ]);
        var imgWrap = el("div", { class: "shell-dock-field", hidden: true }, [
          el("span", { text: "Picture (PNG, JPG or WebP)" }),
          imageInput
        ]);
        var previewBtn = el("button", {
          type: "button",
          id: "shell-chat-gpu-preview",
          class: "primary",
          text: "Show cost and time"
        });
        var quoteBox = el("div", { id: "shell-chat-gpu-quote", class: "shell-gpu-chat-quote", hidden: true });
        var approveBtn = el("button", {
          type: "button",
          id: "shell-chat-gpu-approve",
          class: "primary",
          hidden: true,
          text: "Approve and start"
        });
        var denyBtn = el("button", {
          type: "button",
          id: "shell-chat-gpu-cancel",
          class: "ghost",
          hidden: true,
          text: "Do not start"
        });
        var msgLine = el("div", { class: "shell-gpu-chat-msg", role: "status" });

        function setKind(k) {
          selectedKind = k;
          btnKindChat.classList.toggle("on", k === "chat");
          btnKind3d.classList.toggle("on", k === "3d");
          chatWrap.hidden = k !== "chat";
          imgWrap.hidden = k !== "3d";
          activeApprovalId = null;
          quoteBox.hidden = true;
          approveBtn.hidden = true;
          denyBtn.hidden = true;
          msgLine.textContent = "";
        }
        btnKindChat.addEventListener("click", function () { setKind("chat"); });
        btnKind3d.addEventListener("click", function () { setKind("3d"); });

        previewBtn.addEventListener("click", async function () {
          if (isAgentPrivate(activeAgentObj())) {
            msgLine.textContent = "Rented GPU jobs leave this PC and are blocked for private agents.";
            return;
          }
          msgLine.textContent = "";
          activeApprovalId = null;
          quoteBox.hidden = true;
          approveBtn.hidden = true;
          denyBtn.hidden = true;
          previewBtn.disabled = true;
          try {
            var imgData = "";
            if (selectedKind === "3d") {
              var f = imageInput.files && imageInput.files[0];
              imgData = f ? await readFileAsDataUrl(f) : "";
            }
            var q = await fetchJson("/api/modal-jobs/preview", {
              method: "POST",
              headers: { "Content-Type": "application/json" },
              body: JSON.stringify({
                kind: selectedKind,
                prompt: selectedKind === "chat" ? promptArea.value : "",
                image_base64: imgData,
                private: false,
                adult: false
              })
            });
            activeApprovalId = q.approval_id || null;
            quoteBox.replaceChildren(
              el("dl", { class: "shell-kv-dl" }, [
                el("dt", { text: "Job" }), el("dd", { text: q.what_will_run || selectedKind }),
                el("dt", { text: "Where" }), el("dd", { text: q.where || "Modal rented GPU" }),
                el("dt", { text: "Estimated time" }), el("dd", { text: "about " + (q.estimated_minutes != null ? q.estimated_minutes : "?") + " min (auto-stops after " + (q.time_limit_minutes != null ? q.time_limit_minutes : "?") + " min)" }),
                el("dt", { text: "Estimated cost" }), el("dd", { text: money(q.estimated_cost_usd) }),
                el("dt", { text: "Credit left" }), el("dd", { text: money(q.credit_left_estimate_usd) + " (limit " + money(q.monthly_limit_usd) + ")" })
              ]),
              q.privacy ? el("p", { class: "shell-gpu-quote-note", text: q.privacy }) : null
            );
            quoteBox.hidden = false;
            approveBtn.hidden = !activeApprovalId;
            denyBtn.hidden = false;
          } catch (err) {
            msgLine.textContent = (err && err.message) ? err.message : "Could not calculate cost and time.";
          } finally {
            previewBtn.disabled = false;
          }
        });

        denyBtn.addEventListener("click", function () {
          activeApprovalId = null;
          quoteBox.hidden = true;
          approveBtn.hidden = true;
          denyBtn.hidden = true;
          msgLine.textContent = "Not started. No cloud GPU was turned on.";
        });

        approveBtn.addEventListener("click", async function () {
          if (!activeApprovalId) return;
          if (isAgentPrivate(activeAgentObj())) {
            msgLine.textContent = "Rented GPU jobs leave this PC and are blocked for private agents.";
            return;
          }
          var idToStart = activeApprovalId;
          activeApprovalId = null;
          approveBtn.disabled = true;
          try {
            var started = await fetchJson("/api/modal-jobs/start", {
              method: "POST",
              headers: { "Content-Type": "application/json" },
              body: JSON.stringify({ approval_id: idToStart, approved: true })
            });
            closeChatDock();
            var gpuPill = el("span", { class: "pill warn", text: (started && started.status) || "Running" });
            var gpuLine = el("p", { text: "Running on the rented GPU. It stops by itself when done." });
            var gpuResult = el("pre", { class: "shell-skill-output", hidden: true });
            var gpuCard = appendSyntheticThreadCard("shell-msg-agent shell-gpu-result-card", [
              el("div", { class: "shell-inline-card-head" }, [
                el("strong", { text: "Rented GPU job" }),
                gpuPill
              ]),
              gpuLine,
              gpuResult,
              el("button", {
                type: "button",
                class: "ghost",
                text: "Open Rented GPU jobs",
                onclick: function () { openAiSetup("gpu"); }
              })
            ]);
            showToast("Rented GPU job started");
            var gpuJobId = started && (started.job_id || started.id || (started.job && started.job.id));
            var gpuPolls = 0;
            var gpuTimer = setInterval(async function () {
              gpuPolls++;
              try {
                var stt = await fetchJson("/api/modal-jobs/status");
                var jobs = (stt && Array.isArray(stt.jobs)) ? stt.jobs : [];
                var job = gpuJobId ? jobs.find(function (j) { return j.id === gpuJobId; }) : jobs[jobs.length - 1];
                if (!job) return;
                if (job.status === "finished" || job.status === "done" || job.status === "completed") {
                  clearInterval(gpuTimer);
                  gpuPill.className = "pill";
                  gpuPill.textContent = "Done";
                  var txt = job.result_text || "";
                  try { var parsed = JSON.parse(txt); if (parsed && typeof parsed.reply === "string") txt = parsed.reply; } catch (_) {}
                  gpuLine.textContent = txt ? "Result:" : (job.message || "Finished.");
                  if (txt) { gpuResult.hidden = false; gpuResult.textContent = txt; }
                } else if (job.status === "failed" || job.status === "cancelled") {
                  clearInterval(gpuTimer);
                  gpuPill.className = job.status === "failed" ? "pill bad" : "pill off";
                  gpuPill.textContent = job.status === "failed" ? "Failed" : "Cancelled";
                  gpuLine.textContent = job.message || job.status;
                } else {
                  gpuPill.textContent = "Running";
                  gpuLine.textContent = (job.message || "Running on the rented GPU.") + (job.elapsed_seconds != null ? " (" + Math.round(job.elapsed_seconds) + "s)" : "");
                }
              } catch (_) {}
              if (gpuPolls > 600) clearInterval(gpuTimer);
            }, 2000);
          } catch (err) {
            msgLine.textContent = (err && err.message) ? err.message : "Could not start rented GPU job.";
            approveBtn.disabled = false;
          }
        });

        chatDockEl.replaceChildren(
          el("div", { class: "shell-dock-card shell-gpu-chat-card" }, [
            el("div", { class: "shell-dock-head" }, [
              el("strong", { text: "Rented GPU job (Modal · paid)" }),
              el("button", { type: "button", class: "ghost shell-dock-close", text: "×", "aria-label": "Close", onclick: closeChatDock })
            ]),
            el("div", { class: "shell-gpu-tabs" }, [btnKindChat, btnKind3d]),
            chatWrap,
            imgWrap,
            el("div", { class: "shell-dock-actions" }, [previewBtn]),
            quoteBox,
            el("div", { class: "shell-dock-actions" }, [approveBtn, denyBtn]),
            msgLine
          ])
        );
      }

      menuItemGpu.addEventListener("click", function () {
        closeComposerMenu();
        openRentedGpuDock();
      });

      var newestScrollCleanup = null;
      function scrollChatToNewest() {
        if (!botThreadEl) return;
        if (newestScrollCleanup) newestScrollCleanup();
        var agent = ($("bot-select") || {}).value;
        var stopped = false;
        var timers = [];
        var observer = null;
        var mutation = null;
        function stop() {
          stopped = true;
          timers.forEach(clearTimeout);
          timers = [];
          if (observer) observer.disconnect();
          if (mutation) mutation.disconnect();
          botThreadEl.removeEventListener("wheel", stop);
          botThreadEl.removeEventListener("touchstart", stop);
          botThreadEl.removeEventListener("pointerdown", stop);
          if (newestScrollCleanup === stop) newestScrollCleanup = null;
        }
        function go() {
          if (stopped) return;
          if (($("bot-select") || {}).value !== agent) { stop(); return; }
          botThreadEl.scrollTop = botThreadEl.scrollHeight;
        }
        newestScrollCleanup = stop;
        go();
        requestAnimationFrame(function () { go(); requestAnimationFrame(go); });
        if (window.ResizeObserver) {
          observer = new ResizeObserver(go);
          observer.observe(botThreadEl);
        }
        function observeChildren() {
          if (!observer) return;
          Array.prototype.forEach.call(botThreadEl.children, function (child) { observer.observe(child); });
        }
        observeChildren();
        if (window.MutationObserver) {
          mutation = new MutationObserver(function () { observeChildren(); go(); });
          mutation.observe(botThreadEl, { childList: true, subtree: true });
        }
        [150, 450, 900, 1600, 2500].forEach(function (ms) { timers.push(setTimeout(go, ms)); });
        timers.push(setTimeout(stop, 3500));
        botThreadEl.addEventListener("wheel", stop, { passive: true });
        botThreadEl.addEventListener("touchstart", stop, { passive: true });
        botThreadEl.addEventListener("pointerdown", stop, { passive: true });
      }
      window.scrollChatToNewest = scrollChatToNewest;

      // ---- Stage 2 Feature 2: Inline Approvals in chat (including paid-cloud approval) ----
      function renderInlineApprovals() {
        var list = [];
        var seenIds = {};
        var activeForApprovals = activeAgentObj();
        var activeApprovalAgentId = activeForApprovals ? activeForApprovals.id : "";
        if (Array.isArray(shellState.pendingApprovals)) {
          shellState.pendingApprovals.forEach(function (item) {
            if (!item || !item.id || seenIds[item.id]) return;
            // Approvals tied to an agent only show in that agent's chat.
            var owner = item.detail && item.detail.agent_id;
            if (owner && owner !== activeApprovalAgentId) return;
            seenIds[item.id] = true;
            list.push(item);
          });
        }
        var toolPending = shellState.agentToolPending;
        if (toolPending && toolPending.agentId === activeApprovalAgentId && toolPending.id && !seenIds[toolPending.id]) {
          seenIds[toolPending.id] = true;
          list.push(toolPending);
        }
        if (shellState.inlinePaidApproval && shellState.inlinePaidApproval.id && !seenIds[shellState.inlinePaidApproval.id]
            && (!shellState.inlinePaidApproval.agentId || shellState.inlinePaidApproval.agentId === activeApprovalAgentId)) {
          seenIds[shellState.inlinePaidApproval.id] = true;
          list.push(shellState.inlinePaidApproval);
        }

        inlineApprovalsEl.replaceChildren();
        inlineApprovalsEl.hidden = !list.length;
        list.forEach(function (item) {
          var isPaid = item.kind === "paid_cloud";
          var reasonText = (item.detail && item.detail.reason) || item.reason || "";
          var allowBtn = el("button", {
            type: "button",
            class: "primary",
            text: "Allow"
          });
          var denyBtn = el("button", {
            type: "button",
            class: "danger",
            text: "Deny"
          });
          var noteEl = el("div", { class: "shell-inline-approval-status" });

          async function decide(decision) {
            allowBtn.disabled = true;
            denyBtn.disabled = true;
            noteEl.textContent = decision === "allow" ? "Allowing…" : "Denying…";
            try {
              if (item.kind === "agent_tool") {
                await fetchJson("/api/agents/" + encodeURIComponent(item.agentId) + "/approve", {
                  method: "POST",
                  headers: { "Content-Type": "application/json" },
                  body: JSON.stringify({ approval_id: item.id, approve: decision === "allow" })
                });
                if (shellState.agentToolPending && shellState.agentToolPending.id === item.id) shellState.agentToolPending = null;
                shellState.pendingApprovals = (shellState.pendingApprovals || []).filter(function (p) { return p && p.id !== item.id; });
                renderInlineApprovals();
                showToast(decision === "allow" ? "Allowed" : "Denied");
                if (botStatusEl) botStatusEl.textContent = "";
                var sel = $("bot-select");
                if (sel) sel.dispatchEvent(new CustomEvent("shell-refresh-thread", { detail: { scroll: decision === "allow" } }));
                setTimeout(function () { syncInlineApprovals(); scheduleSyncThreadFileCards(); }, 400);
                return;
              }
              await fetchJson("/api/approvals/" + encodeURIComponent(item.id) + "/decide", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ decision: decision })
              });
              var savedPaid = shellState.inlinePaidApproval;
              if (savedPaid && savedPaid.id === item.id) {
                shellState.inlinePaidApproval = null;
              }
              shellState.pendingApprovals = (shellState.pendingApprovals || []).filter(function (p) {
                return p && p.id !== item.id;
              });
              renderInlineApprovals();

              var paidAgentId = (item.detail && item.detail.agent_id) || (savedPaid && savedPaid.id === item.id && savedPaid.agentId) || "";
              var paidSavedMessage =
                loadPaidMessage(item.id) ||
                (savedPaid && savedPaid.id === item.id && savedPaid.message) ||
                (paidAgentId && shellState.pendingChatMessage[paidAgentId]) ||
                "";
              if (decision === "allow" && isPaid) {
                var activeA = activeAgentObj();
                var targetAgentId = paidAgentId || (activeA && activeA.id) || "";
                var msgToResend = paidSavedMessage;
                var alreadyResent = shellState.resentPaidApprovals[item.id];
                shellState.resentPaidApprovals[item.id] = true;
                if (targetAgentId) shellState.pendingChatMessage[targetAgentId] = "";
                clearPaidMessage(item.id);
                if (msgToResend && botInputEl && botSendForm && !alreadyResent) {
                  showToast("Approved — sending message…");
                  setTimeout(async function () {
                    try {
                      var currentAgent = activeAgentObj();
                      if (!currentAgent || currentAgent.id !== targetAgentId) {
                        // Send approved work only to the agent that requested it.
                        await fetchJson("/api/agents/" + encodeURIComponent(targetAgentId) + "/chat", {
                          method: "POST",
                          headers: { "Content-Type": "application/json" },
                          body: JSON.stringify({ message: msgToResend, session: currentSessionId() })
                        });
                        return;
                      }
                      var existingDraft = botInputEl.value;
                      var parsed = window.splitChatAttachments(msgToResend);
                      window.__shellOutgoing = {
                        agentId: targetAgentId,
                        message: msgToResend,
                        draft: parsed.text,
                        resend: true
                      };
                      botInputEl.value = parsed.text || "Attached file";
                      if (botStatusEl) botStatusEl.textContent = "";
                      botSendForm.requestSubmit();
                      if (existingDraft && existingDraft !== parsed.text) {
                        var restoreTimer = setInterval(function () {
                          if (botInputEl.disabled) return;
                          clearInterval(restoreTimer);
                          if (($("bot-select") || {}).value === targetAgentId && !botInputEl.value) {
                            botInputEl.value = existingDraft;
                            if (window.resizeChatComposer) window.resizeChatComposer();
                          }
                        }, 100);
                      }
                    } catch (err) {
                      if (botStatusEl) botStatusEl.textContent = (err && err.message) || "Could not send the approved message.";
                    }
                  }, 60);
                } else {
                  showToast("Approved");
                  scrollChatToNewest();
                }
              } else if (decision === "deny") {
                if (isPaid) {
                  var denyAgent = activeAgentObj();
                  var sameAgent = denyAgent && (!paidAgentId || denyAgent.id === paidAgentId);
                  var existingAttachments = sameAgent && shellState.attachedForAgent && shellState.attachedForAgent[denyAgent.id];
                  var restored = false;
                  if (paidSavedMessage && sameAgent && botInputEl && !botInputEl.value.trim() && !(existingAttachments && existingAttachments.length)) {
                    var deniedParts = window.splitChatAttachments(paidSavedMessage);
                    botInputEl.value = deniedParts.text;
                    if (deniedParts.files.length) {
                      shellState.attachedForAgent = shellState.attachedForAgent || {};
                      shellState.attachedForAgent[denyAgent.id] = deniedParts.files;
                    }
                    restored = true;
                    renderPendingChatAttachments();
                    if (window.resizeChatComposer) window.resizeChatComposer();
                    botInputEl.focus();
                  }
                  if (paidAgentId) shellState.pendingChatMessage[paidAgentId] = "";
                  clearPaidMessage(item.id);
                  if (sameAgent && botStatusEl) {
                    botStatusEl.textContent = "Paid cloud was denied. Nothing was sent online." +
                      (restored ? " Your message is back in the composer." :
                        (paidSavedMessage ? " Your current draft was kept. The denied message is below." : ""));
                    if (!restored && paidSavedMessage) {
                      appendSyntheticThreadCard("shell-msg-agent shell-denied-message", [
                        el("p", { text: "Denied message: " + window.chatAttachmentSummary(paidSavedMessage) })
                      ]);
                      scrollChatToNewest();
                    }
                  }
                } else if (botStatusEl) {
                  botStatusEl.textContent = "Action denied.";
                }
                showToast("Denied");
              } else {
                showToast("Allowed");
              }
              setTimeout(syncInlineApprovals, 250);
            } catch (err) {
              allowBtn.disabled = false;
              denyBtn.disabled = false;
              noteEl.textContent = (err && err.message) ? err.message : "Could not record decision.";
            }
          }

          allowBtn.addEventListener("click", function () { decide("allow"); });
          denyBtn.addEventListener("click", function () { decide("deny"); });

          inlineApprovalsEl.appendChild(
            el("div", { class: "shell-inline-approval", "data-approval-id": item.id }, [
              el("div", { class: "shell-inline-approval-copy" }, [
                el("span", { class: "pill warn", text: isPaid ? "Paid cloud approval" : "Approval needed" }),
                el("strong", { text: item.summary || "Action requires your approval" }),
                reasonText ? el("div", { class: "shell-inline-approval-reason", text: reasonText }) : null,
                noteEl
              ]),
              el("div", { class: "shell-inline-approval-actions" }, [allowBtn, denyBtn])
            ])
          );
        });
      }

      async function syncInlineApprovals() {
        try {
          var data = await fetchJson("/api/approvals");
          shellState.pendingApprovals = (data && Array.isArray(data.pending)) ? data.pending : [];
          if (shellState.inlinePaidApproval && shellState.inlinePaidApproval.id) {
            var stillPending = shellState.pendingApprovals.some(function (p) {
              return p && p.id === shellState.inlinePaidApproval.id;
            });
            // Keep inlinePaidApproval only if it hasn't been decided yet
            if (!stillPending && Array.isArray(data.items)) {
              var resolved = data.items.some(function (it) {
                return it && it.id === shellState.inlinePaidApproval.id && it.state && it.state !== "pending";
              });
              if (resolved) shellState.inlinePaidApproval = null;
            }
          }
          renderInlineApprovals();
        } catch (_) {}

        // Also check /api/agents/:id/pending so agent tool approvals stay synced
        try {
          var a = activeAgentObj();
          if (a && shellState.panel === "bot-chat") {
            var pend = await fetchJson("/api/agents/" + encodeURIComponent(a.id) + "/pending");
            var pa = pend && pend.pending_approval;
            if (pa && pa.id) {
              if (window.rememberChatToolApproval) window.rememberChatToolApproval(a.id, pa);
              shellState.agentToolPending = {
                id: pa.id,
                kind: "agent_tool",
                agentId: a.id,
                tool: pa.tool,
                summary: friendlyToolApproval(pa),
                reason: pa.message ? ("For your message: " + window.chatAttachmentSummary(pa.message)) : ""
              };
            } else if (shellState.agentToolPending && shellState.agentToolPending.agentId === a.id) {
              shellState.agentToolPending = null;
            }
          } else {
            shellState.agentToolPending = null;
          }
          renderInlineApprovals();
        } catch (_) {}
        syncApprovalBannerVisibility();
      }

      function friendlyToolApproval(pa) {
        var tool = String(pa.tool || "");
        var args = pa.args && typeof pa.args === "object" ? pa.args : {};
        var path = args.path || args.file_path || "";
        if ((tool === "vfs_write" || tool === "write_file") && path) return "Save the file " + path;
        if (tool === "vfs_append" && path) return "Add to the file " + path;
        if (tool === "edit_file" && path) return "Edit the file " + path;
        if (tool === "vfs_delete" && path) return "Delete the file " + path;
        if (tool === "media_generate") return "Make " + (args.category === "video" ? "a video" : "an image") + (args.prompt ? ": " + args.prompt : "");
        if (tool === "skill_run") return "Run the skill " + formatSkillName(args.name || "");
        return "Run " + (tool ? tool.replace(/_/g, " ") : "an action") + " on this PC";
      }

      // The old top banner duplicates the inline approval in chat; hide it while chat shows the same request.
      function syncApprovalBannerVisibility() {
        var banner = $("approval-banner");
        if (!banner) return;
        var inChat = shellState.panel === "bot-chat";
        var id = banner.dataset.id;
        var shownInline = !inlineApprovalsEl.hidden && (!id || !!inlineApprovalsEl.querySelector('[data-approval-id="' + id + '"]'));
        banner.classList.toggle("shell-banner-dup", !!(inChat && banner.classList.contains("show")));
      }

      function loadPaidMessage(id) {
        try { return localStorage.getItem("shell-paid-msg-" + id) || ""; } catch (_) { return ""; }
      }
      function savePaidMessage(id, msg) {
        try { if (id && msg) localStorage.setItem("shell-paid-msg-" + id, msg); } catch (_) {}
      }
      function clearPaidMessage(id) {
        try { localStorage.removeItem("shell-paid-msg-" + id); } catch (_) {}
      }

      var pendingAttachmentsEl = el("div", { id: "shell-pending-attachments", hidden: true });
      if (botSendForm && botSendForm.parentNode) botSendForm.parentNode.insertBefore(pendingAttachmentsEl, botSendForm);
      var pendingAttachmentKey = "";
      function renderPendingChatAttachments() {
        var a = activeAgentObj();
        var files = a && shellState.attachedForAgent && shellState.attachedForAgent[a.id] || [];
        var key = JSON.stringify([a && a.id, files.map(function (f) { return f.path; }), !!(botSendForm && botSendForm.hidden)]);
        if (key === pendingAttachmentKey) return;
        pendingAttachmentKey = key;
        pendingAttachmentsEl.replaceChildren();
        pendingAttachmentsEl.hidden = !files.length || !!(botSendForm && botSendForm.hidden);
        files.forEach(function (f, idx) {
          var remove = el("button", {
            type: "button",
            class: "ghost",
            "aria-label": "Remove attachment " + f.path,
            text: "×",
            onclick: function () {
              var currentFiles = shellState.attachedForAgent[a.id] || [];
              currentFiles.splice(idx, 1);
              renderPendingChatAttachments();
            }
          });
          pendingAttachmentsEl.appendChild(el("span", { class: "shell-pending-attachment" }, [
            el("span", { text: "📎 " + f.path }), remove
          ]));
        });
      }
      window.renderPendingChatAttachments = renderPendingChatAttachments;
      setInterval(renderPendingChatAttachments, 500);

      // Hook #bot-send submit (capture phase) for plain-word media detection & pending message tracking
      if (botSendForm && botInputEl) {
        botSendForm.addEventListener("submit", function (ev) {
          if (window.__shellOutgoing && window.__shellOutgoing.resend) {
            shellState.pendingChatMessage[window.__shellOutgoing.agentId] = window.__shellOutgoing.message;
            return;
          }
          window.__shellOutgoing = null;
          var text = (botInputEl.value || "").trim();
          var intent = detectMediaIntent(text);
          if (intent) {
            ev.preventDefault();
            ev.stopImmediatePropagation();
            closeComposerMenu();
            if (!intent.prompt) {
              openMediaDock(intent.category, "");
            } else {
              botInputEl.value = "";
              startMediaGeneration(intent.category, intent.prompt);
            }
            return;
          }
          var a = activeAgentObj();
          if (a && text) {
            var att = shellState.attachedForAgent && shellState.attachedForAgent[a.id];
            if (att && att.length) {
              var extra = att.map(function (f) {
                return "\n\nAttached file " + f.path + ":\n" + f.text;
              }).join("");
              var attachedNow = att.slice();
              shellState.attachedForAgent[a.id] = [];
              var draftText = text;
              text = text + extra;
              window.__shellOutgoing = {
                agentId: a.id,
                message: text,
                draft: draftText,
                restore: function () {
                  shellState.attachedForAgent[a.id] = attachedNow.concat(shellState.attachedForAgent[a.id] || []);
                  renderPendingChatAttachments();
                }
              };
              renderPendingChatAttachments();
            }
            shellState.pendingChatMessage[a.id] = text;
          }
        }, true);
      }

      // Non-invasively observe /api/agents/:id/chat responses for paid-cloud approvals & file cards
      if (window.fetch && !window.__shellFetchHooked) {
        window.__shellFetchHooked = true;
        var origFetch = window.fetch.bind(window);
        window.fetch = function (input, init) {
          var urlStr = typeof input === "string" ? input : (input && input.url ? input.url : "");
          var chatMatch = urlStr.match(/\/api\/agents\/([^/?#]+)\/chat(?:\?|$)/);
          var sentMessage = "";
          if (chatMatch && init && typeof init.body === "string") {
            try {
              var parsedBody = JSON.parse(init.body);
              if (parsedBody && typeof parsedBody.message === "string") {
                sentMessage = parsedBody.message;
              }
            } catch (_) {}
          }
          var promise = origFetch(input, init);
          if (chatMatch) {
            var agentId = decodeURIComponent(chatMatch[1]);
            if (sentMessage) shellState.pendingChatMessage[agentId] = sentMessage;
            promise.then(function (res) {
              if (!res || !res.ok || typeof res.clone !== "function") return;
              res.clone().json().then(function (data) {
                if (!data || typeof data !== "object") return;
                if ((data.needs_paid_approval || data.pending_paid_approval) && data.approval_id) {
                  shellState.inlinePaidApproval = {
                    id: data.approval_id,
                    kind: "paid_cloud",
                    summary: data.reply || "Paid cloud AI requires your approval before sending online.",
                    reason: (data.route && data.route.reason) || "",
                    agentId: agentId,
                    message: sentMessage || shellState.pendingChatMessage[agentId] || ""
                  };
                  savePaidMessage(data.approval_id, sentMessage || shellState.pendingChatMessage[agentId] || "");
                  renderInlineApprovals();
                  setTimeout(syncInlineApprovals, 150);
                } else {
                  if (Array.isArray(data.files) && data.files.length) {
                    rememberAgentFiles(agentId, data.files);
                  }
                  scheduleSyncThreadFileCards();
                  setTimeout(function () {
                    loadOverviewCompactLists();
                    if (shellState.activeSideTab === "files") loadSideFiles();
                  }, 250);
                }
              }).catch(function () {});
            }).catch(function () {});
          }
          return promise;
        };
      }

      // ==================== 6. Build Simple New Agent Modal ====================
      var newNameInput = el("input", {
        id: "shell-new-name",
        type: "text",
        required: true,
        maxlength: "80",
        placeholder: "e.g. Research Helper"
      });
      var newPurposeInput = el("textarea", {
        id: "shell-new-purpose",
        placeholder: "Describe what this agent should help you with…"
      });
      var newPrivateInput = el("input", {
        id: "shell-new-private",
        type: "checkbox"
      });
      var newPrivateTouched = false;
      var newPrivateRow = el("label", { class: "shell-new-private-toggle", for: "shell-new-private" }, [
        newPrivateInput,
        el("span", { text: "Keep private on this PC (never sent online)" })
      ]);
      var newStatusEl = el("p", { id: "shell-new-status", role: "status" });
      var newCancelBtn = el("button", { type: "button", class: "ghost", text: "Cancel" });
      var newSubmitBtn = el("button", {
        type: "submit",
        class: "primary",
        id: "shell-new-submit",
        text: "Create and start chatting"
      });

      var advFullBtn = el("button", { type: "button", class: "ghost", text: "Full agent settings" });
      var advOutsideBtn = el("button", { type: "button", class: "ghost", text: "Connect an outside agent" });
      var advCodingBtn = el("button", { type: "button", class: "ghost", text: "Start a coding agent" });

      var newAgentForm = el("form", { id: "shell-new-agent-form" }, [
        el("div", { class: "shell-modal-head" }, [
          el("h2", { text: "New agent" }),
          el("button", {
            type: "button",
            class: "ghost shell-panel-close",
            "aria-label": "Close",
            text: "×",
            onclick: function () {
              if (newAgentDialog.open) newAgentDialog.close();
            }
          })
        ]),
        el("div", { class: "shell-modal-body" }, [
          el("div", { class: "shell-field" }, [
            el("label", { for: "shell-new-name", text: "Name" }),
            newNameInput
          ]),
          el("div", { class: "shell-field" }, [
            el("label", { for: "shell-new-purpose", text: "What is it for?" }),
            newPurposeInput
          ]),
          newPrivateRow,
          el("div", { class: "shell-auto-callout", text: "AI: Auto. Picks the best fit for this PC and keeps private work on this PC." }),
          el("details", { class: "shell-modal-advanced" }, [
            el("summary", { text: "Advanced (optional)" }),
            el("div", { class: "shell-modal-advanced-actions" }, [advFullBtn, advOutsideBtn, advCodingBtn])
          ]),
          newStatusEl
        ]),
        el("div", { class: "shell-modal-foot" }, [newCancelBtn, newSubmitBtn])
      ]);

      var newAgentDialog = el("dialog", {
        id: "shell-new-agent-dialog",
        "aria-label": "Create new agent"
      }, [newAgentForm]);
      document.body.appendChild(newAgentDialog);

      // ==================== 7. Build AI Setup (#free-stack) Landing & Sub-Views ====================
      var freeStack = $("free-stack");
      var stackMap = $("stack-map");
      var stackSetup = $("stack-setup");

      // Status pill bar at top of AI setup landing
      var pillRouter = el("span", { class: "pill off", id: "shell-status-router", text: "AI router · checking…" });
      var pillOllama = el("span", { class: "pill off", id: "shell-status-ollama", text: "Private chat (Ollama) · checking…" });
      var pillComfy = el("span", { class: "pill off", id: "shell-status-comfy", text: "Images on this PC (ComfyUI) · checking…" });
      var pillGpu = el("span", { class: "pill warn", text: "Rented GPU · asks before each job" });
      var aiRefreshBtn = el("button", { type: "button", class: "ghost shell-status-refresh", id: "shell-ai-refresh", text: "Refresh" });

      var statusBar = el("div", { class: "shell-status-bar" }, [
        pillRouter,
        pillOllama,
        pillComfy,
        pillGpu,
        aiRefreshBtn
      ]);

      // Box 1: This PC
      var pcPill = el("span", { class: "pill off shell-box-st", text: "Checking…" });
      var pcDlChat = el("dd", { text: "Checking Ollama…" });
      var pcDlCoding = el("dd", { text: "Checking…" });
      var pcDlImages = el("dd", { text: "Checking…" });
      var pcDlVideo = el("dd", { text: "Checking…" });
      var pcManageBtn = el("button", { type: "button", id: "shell-open-pc", class: "primary", text: "Manage local models" });
      var pcComfyBtn = el("button", { type: "button", class: "ghost", text: "Images on this PC (ComfyUI)" });

      var pcBox = el("div", { class: "shell-ai-box box-pc", "data-open-subview": "pc" }, [
        el("h3", { text: "This PC" }),
        pcPill,
        el("p", { text: "Private chat and local models that run on your computer. Free, and nothing leaves this PC." }),
        el("dl", { class: "shell-box-dl" }, [
          el("dt", { text: "Chat" }), pcDlChat,
          el("dt", { text: "Coding" }), pcDlCoding,
          el("dt", { text: "Images" }), pcDlImages,
          el("dt", { text: "Video" }), pcDlVideo
        ]),
        el("div", { class: "shell-ai-box-actions" }, [pcManageBtn, pcComfyBtn])
      ]);

      // Box 2: Free cloud AI
      var cloudPill = el("span", { class: "pill off shell-box-st", text: "0 of 4 keys saved" });
      var cloudServiceRows = {};
      var cloudSubServiceRows = {};
      var cloudServiceList = el("div", { class: "shell-service-list" });
      var cloudSubServiceList = el("div", { class: "shell-service-list shell-sub-service-list" });
      ["Gemini", "Groq", "NVIDIA NIM", "OpenRouter"].forEach(function (svc) {
        var stateSpan = el("span", { class: "shell-service-state no", text: "○ No key saved" });
        cloudServiceRows[svc] = stateSpan;
        cloudServiceList.appendChild(
          el("div", { class: "shell-service-row" }, [
            el("span", { class: "shell-service-name", text: svc }),
            stateSpan
          ])
        );
        var subStateSpan = el("span", { class: "shell-service-state no", text: "○ No key saved" });
        cloudSubServiceRows[svc] = subStateSpan;
        cloudSubServiceList.appendChild(
          el("div", { class: "shell-service-row" }, [
            el("span", { class: "shell-service-name", text: svc }),
            subStateSpan
          ])
        );
      });
      var cloudManageBtn = el("button", { type: "button", id: "shell-open-cloud", class: "primary", text: "Manage online services" });

      var cloudBox = el("div", { class: "shell-ai-box", "data-open-subview": "cloud" }, [
        el("h3", { text: "Free cloud AI" }),
        cloudPill,
        el("p", { text: "Online AI within free limits. If one service fails, another takes over. These companies may save your messages." }),
        cloudServiceList,
        el("div", { class: "shell-ai-box-actions" }, [cloudManageBtn])
      ]);

      // Box 3: Rented GPU jobs
      var gpuCostsBox = el("div", { class: "shell-modal-costs-box", hidden: true }, [
        el("p", null, [
          "Modal requires a ",
          el("a", { href: "https://modal.com/docs/guide/gpu", target: "_blank", rel: "noopener", text: "payment method" }),
          " to use its graphics cards. Starter includes $30/month credit, then about $1.99/hr billed by the second (including startup and a minute or two after). ",
          el("a", { href: "https://modal.com/pricing", target: "_blank", rel: "noopener", text: "Check Modal's current prices" }),
          "."
        ])
      ]);
      var gpuOpenBtn = el("button", { type: "button", id: "shell-open-gpu", class: "primary", text: "Open rented GPU jobs" });
      var gpuCostsBtn = el("button", { type: "button", class: "ghost", text: "Modal costs" });

      var gpuBox = el("div", { class: "shell-ai-box box-gpu", "data-open-subview": "gpu" }, [
        el("h3", { text: "Rented GPU jobs" }),
        el("span", { class: "pill warn shell-box-st", text: "Paid · Modal" }),
        el("p", { text: "Rent a powerful graphics card online for one heavy job at a time, such as a big-model chat or turning a picture into a 3D model." }),
        el("dl", { class: "shell-box-dl" }, [
          el("dt", { text: "Jobs" }), el("dd", { text: "Big-model chat · Picture to 3D" }),
          el("dt", { text: "Cost" }), el("dd", { text: "$30 monthly credit, then about $1.99/hour. Needs a payment method." }),
          el("dt", { text: "Safety" }), el("dd", { text: "Shows cost and time, and asks you before every job. Agents never use it on their own." })
        ]),
        gpuCostsBox,
        el("div", { class: "shell-ai-box-actions" }, [gpuOpenBtn, gpuCostsBtn])
      ]);

      // Box 4: Servers & other computers
      var serversCountDd = el("dd", { text: "0 computers" });
      var serversCloudDd = el("dd", { text: "Not set up" });
      var serversPill = el("span", { class: "pill off shell-box-st", text: "Not set up" });
      var serversManageBtn = el("button", { type: "button", id: "shell-open-servers", class: "primary", text: "Manage servers" });
      var serversCopyBtn = el("button", { type: "button", class: "ghost", text: "Copy cloud server setup message" });

      var serversBox = el("div", { class: "shell-ai-box", "data-open-subview": "servers" }, [
        el("h3", { text: "Servers & other computers" }),
        serversPill,
        el("p", { text: "Keep agents running while this PC is off, and move files between your computers over your private link." }),
        el("dl", { class: "shell-box-dl" }, [
          el("dt", { text: "Connected" }), serversCountDd,
          el("dt", { text: "Cloud server" }), serversCloudDd
        ]),
        el("p", { class: "shell-box-hint", text: "Optional setup: connect another PC or a free cloud server (such as Oracle Always Free, $0)." }),
        el("div", { class: "shell-ai-box-actions" }, [serversManageBtn, serversCopyBtn])
      ]);

      var aiBoxes = el("div", { id: "shell-ai-boxes" }, [pcBox, cloudBox, gpuBox, serversBox]);

      // Auto routing note bar + Amber privacy callout
      var autoRouteVal = el("strong", { id: "shell-auto-route-val", text: "Auto (best fit for this PC)" });
      var autoRouteChangeBtn = el("button", { type: "button", class: "shell-inline-link", text: "Change" });
      var autoRouteBar = el("div", { class: "shell-note-bar emerald" }, [
        el("strong", { text: "Auto routing:" }),
        " non-private jobs run on ",
        autoRouteVal,
        ". Private jobs always stay on this PC. Paid cloud always asks first. ",
        autoRouteChangeBtn
      ]);

      var privacyCallout = el("div", { class: "shell-note-bar amber shell-privacy-callout" }, [
        el("strong", { text: "Private, personal or adult work:" }),
        " use only this PC (Ollama or local models). Online services and rented GPUs leave this PC."
      ]);

      // Compact 3-card help row below the 4 boxes
      var readMsgDrawer = el("pre", { class: "shell-card-drawer shell-setup-preview", hidden: true });
      var readMsgBtn = el("button", { type: "button", class: "ghost", text: "Read message" });
      var copySetupBtn = el("button", { type: "button", class: "ghost", text: "Copy setup message" });

      var notebooksDrawer = el("div", { class: "shell-card-drawer", hidden: true }, [
        el("p", { text: "Web pages where you run several AI jobs at once. Upload a notebook from free-ai-stack/notebooks into Kaggle or Google Colab and run it there. Leaves this PC; free within each service's limits." })
      ]);
      var notebooksToggleBtn = el("button", { type: "button", class: "ghost", text: "How to use" });

      var routerStartBtn = el("button", { type: "button", class: "primary", id: "shell-start-router", text: "Start router", hidden: true });
      var routerHelpBtn = el("button", { type: "button", class: "ghost", text: "Start by hand · Help" });
      var routerHelpDrawer = el("div", { class: "shell-card-drawer", hidden: true }, [
        el("p", { text: "If the AI router is off, start it from your free-ai-stack folder:" }),
        el("ul", null, [
          el("li", null, ["Windows: open ", el("code", { text: "free-ai-stack" }), " and double-click ", el("code", { text: "start-router.bat" }), "."]),
          el("li", null, ["macOS or Linux: open a terminal in ", el("code", { text: "free-ai-stack" }), " and run ", el("code", { text: "bash start-router.sh" }), "."])
        ]),
        el("p", { text: "Leave that window open and click Refresh." })
      ]);

      var moreHelpRow = el("div", { class: "shell-ai-more" }, [
        el("div", { class: "shell-more-card" }, [
          el("h4", { text: "Set up with any AI assistant" }),
          el("p", { text: "Paste one message into any AI and it sets up or guides you." }),
          el("div", { class: "shell-more-actions" }, [copySetupBtn, readMsgBtn]),
          readMsgDrawer
        ]),
        el("div", { class: "shell-more-card" }, [
          el("h4", { text: "Online notebooks" }),
          el("p", { text: "Kaggle and Colab. You open these yourself." }),
          el("div", { class: "shell-more-actions" }, [notebooksToggleBtn]),
          notebooksDrawer
        ]),
        el("div", { class: "shell-more-card" }, [
          el("h4", { text: "AI router" }),
          el("p", { text: "Sends each message to the AI the agent uses." }),
          el("div", { class: "shell-more-actions" }, [routerStartBtn, routerHelpBtn]),
          routerHelpDrawer
        ])
      ]);

      // Bottom links & collapsible reference drawers
      var linkWhichAi = el("button", { type: "button", class: "shell-inline-link", text: "Which AI to choose for an agent" });
      var linkWords = el("button", { type: "button", class: "shell-inline-link", text: "What do these words mean?" });
      var bottomLinks = el("div", { class: "shell-ai-links" }, [linkWhichAi, linkWords]);
      var refDrawerWhich = el("div", { class: "shell-ref-drawer", hidden: true });
      var refDrawerWords = el("div", { class: "shell-ref-drawer", hidden: true });

      var aiHomeView = el("div", { id: "shell-ai-home" }, [
        el("h1", { text: "AI setup" }),
        el("p", { class: "shell-ai-lead", text: "Where your agents' AI can run. Click a box to set it up or change it." }),
        statusBar,
        aiBoxes,
        autoRouteBar,
        privacyCallout,
        moreHelpRow,
        bottomLinks,
        refDrawerWhich,
        refDrawerWords
      ]);

      // --- Sub-view 1: This PC (#shell-pc-view) ---
      var pcBackBtn = el("button", { type: "button", id: "shell-pc-back", class: "shell-back-btn", text: "← AI setup" });
      var pcComfyPill = el("span", { class: "pill off", text: "Checking…" });
      var pcComfyNote = el("p", { class: "muted", text: "ComfyUI makes pictures on your own computer. Free, and stays on this PC when using local models." });
      var pcComfyCard = el("div", { class: "card shell-sub-card", id: "shell-pc-comfy-card" }, [
        el("div", { class: "shell-sub-card-head" }, [
          el("h3", { text: "Images on this PC (ComfyUI)" }),
          pcComfyPill
        ]),
        pcComfyNote
      ]);

      // Stage 2 Feature 6: Simple UI in This PC (#shell-pc-view) for ComfyUI folder & custom workflow
      var comfyDirInput = el("input", {
        type: "text",
        id: "shell-comfy-dir-input",
        placeholder: "Path to your ComfyUI folder (e.g. C:\\ComfyUI or /home/user/ComfyUI)"
      });
      var comfyDirSaveBtn = el("button", {
        type: "button",
        id: "shell-comfy-dir-save",
        class: "primary",
        text: "Save folder"
      });
      var comfyDirStatus = el("div", { id: "shell-comfy-dir-status", class: "shell-comfy-status", role: "status" });

      var wfNameInput = el("input", {
        type: "text",
        id: "shell-wf-name",
        placeholder: "Workflow name (e.g. My Flux image)"
      });
      var wfCatSelect = el("select", { id: "shell-wf-cat" }, [
        el("option", { value: "image", text: "Image" }),
        el("option", { value: "video", text: "Video" })
      ]);
      var wfPathInput = el("input", {
        type: "text",
        id: "shell-wf-path",
        placeholder: "Path to ComfyUI API workflow JSON file"
      });
      var wfNodeInput = el("input", {
        type: "text",
        id: "shell-wf-node",
        placeholder: "Prompt node ID (optional, e.g. 6)"
      });
      var wfSaveBtn = el("button", {
        type: "button",
        id: "shell-wf-save",
        class: "primary",
        text: "Save workflow"
      });
      var wfStatus = el("div", { id: "shell-wf-status", class: "shell-comfy-status", role: "status" });

      comfyDirSaveBtn.addEventListener("click", async function () {
        var dir = comfyDirInput.value.trim();
        if (!dir) {
          comfyDirStatus.textContent = "Enter the full path to your ComfyUI folder.";
          comfyDirInput.focus();
          return;
        }
        comfyDirSaveBtn.disabled = true;
        comfyDirStatus.textContent = "Saving…";
        try {
          var res = await fetchJson("/api/local-models/comfyui-dir", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ comfyui_dir: dir })
          });
          comfyDirStatus.textContent = (res && res.message) || "Saved ComfyUI folder.";
          showToast("Saved ComfyUI folder");
          syncLocalModelsSummary();
        } catch (err) {
          comfyDirStatus.textContent = (err && err.message) ? err.message : "Could not save ComfyUI folder.";
        } finally {
          comfyDirSaveBtn.disabled = false;
        }
      });

      wfSaveBtn.addEventListener("click", async function () {
        var name = wfNameInput.value.trim();
        var category = wfCatSelect.value || "image";
        var wfPath = wfPathInput.value.trim();
        var promptNode = wfNodeInput.value.trim();
        if (!name || !wfPath) {
          wfStatus.textContent = "Enter both a workflow name and the workflow JSON path.";
          return;
        }
        wfSaveBtn.disabled = true;
        wfStatus.textContent = "Saving…";
        try {
          var payload = {
            name: name,
            category: category,
            workflow_path: wfPath
          };
          if (promptNode) payload.prompt_node_id = promptNode;
          var res = await fetchJson("/api/local-models/media/custom-workflow", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(payload)
          });
          wfStatus.textContent = (res && res.message) || ("Saved custom workflow " + name + ".");
          try {
            var savedList = (res && Array.isArray(res.custom_workflows)) ? res.custom_workflows : savedCustomWorkflows().concat([{ name: name, category: category }]);
            localStorage.setItem("shell-custom-workflows", JSON.stringify(savedList.map(function (w) { return { name: w.name, category: w.category }; })));
          } catch (_) {}
          renderSavedWorkflows();
          showToast("Saved workflow " + name);
        } catch (err) {
          wfStatus.textContent = (err && err.message) ? err.message : "Could not save custom workflow.";
        } finally {
          wfSaveBtn.disabled = false;
        }
      });

      var pcComfySetupCard = el("div", { class: "card shell-sub-card", id: "shell-comfy-setup" }, [
        el("div", { class: "shell-sub-card-head" }, [
          el("h3", { text: "ComfyUI folder & custom workflows" })
        ]),
        el("div", { class: "shell-comfy-section" }, [
          el("label", { for: "shell-comfy-dir-input", text: "ComfyUI folder path" }),
          el("div", { class: "shell-comfy-row" }, [comfyDirInput, comfyDirSaveBtn]),
          comfyDirStatus
        ]),
        el("div", { class: "shell-comfy-section shell-comfy-wf-section" }, [
          el("h4", { text: "Add custom ComfyUI workflow" }),
          el("div", { class: "shell-comfy-wf-grid" }, [
            el("label", { class: "shell-comfy-field" }, [
              el("span", { text: "Name" }),
              wfNameInput
            ]),
            el("label", { class: "shell-comfy-field" }, [
              el("span", { text: "Category" }),
              wfCatSelect
            ]),
            el("label", { class: "shell-comfy-field shell-comfy-span2" }, [
              el("span", { text: "Workflow JSON path" }),
              wfPathInput
            ]),
            el("label", { class: "shell-comfy-field shell-comfy-span2" }, [
              el("span", { text: "Prompt node ID (optional)" }),
              wfNodeInput
            ])
          ]),
          el("div", { class: "shell-comfy-row" }, [wfSaveBtn]),
          wfStatus,
          el("div", { id: "shell-wf-saved", class: "shell-comfy-status" })
        ])
      ]);
      function renderSavedWorkflows() {
        var box = $("shell-wf-saved");
        if (!box) return;
        var list = savedCustomWorkflows();
        box.textContent = list.length ? ("Saved workflows: " + list.map(function (w) { return w.name + " (" + w.category + ")"; }).join(", ")) : "";
      }
      renderSavedWorkflows();

      // Move the technical Q8 KV cache note under a collapsed Advanced section.
      (function hideKvNoteUnderAdvanced() {
        var kv = $("lm-kv-note");
        if (!kv || kv.closest(".shell-kv-advanced")) return;
        var det = el("details", { class: "shell-kv-advanced" }, [el("summary", { text: "Advanced" })]);
        kv.parentNode.insertBefore(det, kv);
        det.appendChild(kv);
      })();

      var pcLocalAiState = el("p", { class: "muted", text: "Optional local AI can suggest snapshot names and one-line summaries when Ollama is running." });
      var pcLocalAiLinkBtn = el("button", {
        type: "button",
        class: "ghost",
        text: "Configure Optional local AI in Settings",
        onclick: function () {
          clickLegacyPanel("overview");
          setTimeout(function () {
            var tog = $("local-ai-toggle");
            if (tog) {
              var c = tog.closest(".card") || tog;
              try { c.scrollIntoView({ behavior: "smooth", block: "center" }); } catch (_) {}
            }
          }, 120);
        }
      });
      var pcLocalAiCard = el("div", { class: "card shell-sub-card", id: "shell-pc-local-ai-card" }, [
        el("div", { class: "shell-sub-card-head" }, [
          el("h3", { text: "Optional local AI" })
        ]),
        pcLocalAiState,
        el("div", { class: "row" }, [pcLocalAiLinkBtn])
      ]);

      var pcModelsSlot = el("div", { id: "shell-pc-models-slot" });
      var pcOllamaSlot = el("div", { id: "shell-pc-ollama-slot", class: "card shell-sub-card" });

      var pcView = el("div", { id: "shell-pc-view", class: "shell-ai-subview", hidden: true }, [
        pcBackBtn,
        el("h1", { text: "This PC" }),
        el("p", { class: "shell-ai-lead", text: "Private chat and local models that run on your computer. Free, and nothing leaves this PC." }),
        pcModelsSlot,
        pcOllamaSlot,
        pcComfyCard,
        pcComfySetupCard,
        pcLocalAiCard
      ]);

      // --- Sub-view 2: Free cloud AI (#shell-cloud-view) ---
      var cloudBackBtn = el("button", { type: "button", id: "shell-cloud-back", class: "shell-back-btn", text: "← AI setup" });
      var cloudSubPill = el("span", { class: "pill off", text: "0 of 4 keys saved" });
      var cloudSetupSlot = el("div", { id: "shell-cloud-setup-slot" });
      var cloudView = el("div", { id: "shell-cloud-view", class: "shell-ai-subview", hidden: true }, [
        cloudBackBtn,
        el("h1", { text: "Free cloud AI" }),
        el("p", { class: "shell-ai-lead", text: "Online AI services within free limits. If one service fails, another connected service takes over." }),
        el("div", { class: "card shell-sub-card" }, [
          el("div", { class: "shell-sub-card-head" }, [
            el("h3", { text: "Connected online services" }),
            cloudSubPill
          ]),
          cloudSubServiceList,
          el("p", { class: "muted", style: "margin-top:10px", text: "These companies may save your messages or use them to train AI. Keep private, personal or adult work on this PC." })
        ]),
        cloudSetupSlot
      ]);

      // --- Sub-view 3: Rented GPU jobs (#shell-gpu-view) ---
      var gpuBackBtn = el("button", { type: "button", id: "shell-gpu-back", class: "shell-back-btn", text: "← AI setup" });
      var gpuSetupBanner = el("div", { id: "shell-gpu-setup-banner", class: "shell-gpu-banner", hidden: true }, [
        el("div", { class: "shell-gpu-banner-copy" }, [
          el("strong", { text: "Modal isn't set up on this PC yet." }),
          el("p", { text: "Copy the setup message into any AI assistant to install and sign in to Modal." })
        ]),
        el("button", {
          type: "button",
          class: "primary",
          text: "Copy setup message",
          onclick: function () {
            var btn = $("stack-copy");
            if (btn) btn.click();
          }
        })
      ]);

      var gpuKindChatBtn = el("button", { type: "button", class: "shell-gpu-kind on", "data-mj-kind": "chat" }, [
        el("b", { text: "Big-model chat" }),
        el("small", { text: "gpt-oss-20b on the rented card" })
      ]);
      var gpuKind3dBtn = el("button", { type: "button", class: "shell-gpu-kind", "data-mj-kind": "3d" }, [
        el("b", { text: "Picture to 3D model" }),
        el("small", { text: "Pixal3D · PNG or JPG" })
      ]);
      var gpuKindsBar = el("div", { class: "shell-gpu-kinds" }, [gpuKindChatBtn, gpuKind3dBtn]);

      var gpuLeftCard = el("div", { class: "card shell-gpu-card", id: "shell-gpu-start-card" }, [
        el("h3", { text: "Start a job" }),
        gpuSetupBanner,
        gpuKindsBar
      ]);

      var gpuOpenLicensesBtn = el("button", {
        type: "button",
        class: "shell-inline-link",
        text: "Model licenses",
        onclick: function () {
          var lic = gpuView.querySelector(".shell-gpu-licenses");
          if (lic) {
            lic.open = true;
            try { lic.scrollIntoView({ behavior: "smooth", block: "center" }); } catch (_) {}
          }
        }
      });

      var gpuInfoCard = el("div", { class: "card shell-gpu-card" }, [
        el("h3", { text: "How it works and what it costs" }),
        el("dl", { class: "shell-gpu-facts-dl" }, [
          el("dt", { text: "What it is" }),
          el("dd", { text: "A graphics card rented online from Modal for one job at a time." }),
          el("dt", { text: "What it does" }),
          el("dd", { text: "Big-model chat, and turning a picture into a 3D model." }),
          el("dt", { text: "Cost" }),
          el("dd", { text: "$30 monthly credit on Starter, then about $1.99/hr, counted by the second including start-up; needs a payment method." }),
          el("dt", { text: "Approval" }),
          el("dd", { text: "Shows cost and time first; nothing runs until you approve." }),
          el("dt", { text: "Private work" }),
          el("dd", { text: "Leaves this PC; use this PC for private work." })
        ]),
        el("div", { class: "shell-ai-links", style: "margin-top:12px" }, [
          el("a", { href: "https://modal.com/pricing", target: "_blank", rel: "noopener", text: "Check Modal's current prices" }),
          gpuOpenLicensesBtn
        ])
      ]);

      var gpuRecentJobsSlot = el("div", { id: "shell-gpu-recent-slot" });
      var gpuRecentCard = el("div", { class: "card shell-gpu-card" }, [
        el("h3", { text: "Recent jobs" }),
        gpuRecentJobsSlot
      ]);

      var gpuGrid = el("div", { class: "shell-gpu-grid" }, [
        gpuLeftCard,
        el("div", { class: "shell-gpu-right" }, [gpuInfoCard, gpuRecentCard])
      ]);

      var gpuView = el("div", { id: "shell-gpu-view", class: "shell-ai-subview", hidden: true }, [
        gpuBackBtn,
        el("h1", { text: "Rented GPU jobs" }),
        el("p", { class: "shell-ai-lead", text: "A rented graphics card (Modal, L40S) runs only for a job you approve, then stops." }),
        gpuGrid
      ]);

      // --- Sub-view 4: Servers & other computers (#shell-servers-view) ---
      var serversBackBtn = el("button", { type: "button", id: "shell-servers-back", class: "shell-back-btn", text: "← AI setup" });
      var serversSlot = el("div", { id: "shell-servers-slot" });
      var serversView = el("div", { id: "shell-servers-view", class: "shell-ai-subview", hidden: true }, [
        serversBackBtn,
        el("h1", { text: "Servers & other computers" }),
        el("p", { class: "shell-ai-lead", text: "Keep agents running while this PC is off, and move files between your computers over your private link." }),
        serversSlot
      ]);

      var aiSubViews = {
        pc: pcView,
        cloud: cloudView,
        gpu: gpuView,
        servers: serversView
      };

      // Helper to keep #stack-setup inside #shell-cloud-setup-slot even after ui.html refresh() moves it
      function keepStackSetupInCloudView() {
        if (stackSetup && stackSetup.parentNode !== cloudSetupSlot) {
          cloudSetupSlot.appendChild(stackSetup);
        }
        var setupText = $("stack-setup-text");
        if (setupText && /switchboard/i.test(setupText.textContent || "")) {
          setupText.textContent = setupText.textContent.replace(/Start switchboard/gi, "Start AI router").replace(/switchboard/gi, "AI router");
        }
      }

      // Helper to attach & enhance #modal-jobs inside #shell-gpu-view
      function syncGpuKindButtons() {
        var sel = $("mj-kind");
        var val = sel ? sel.value : "chat";
        gpuKindChatBtn.classList.toggle("on", val === "chat");
        gpuKind3dBtn.classList.toggle("on", val === "3d");
      }

      function syncGpuStartupBanner() {
        var st = $("mj-startup");
        if (!st) return;
        var txt = (st.textContent || "").trim();
        var missing = /modal command was not found|modal.*not found|not installed/i.test(txt);
        gpuSetupBanner.hidden = !missing;
        st.classList.toggle("shell-mj-startup-hidden", missing || !txt);
      }

      function attachModalJobs() {
        var mj = $("modal-jobs");
        if (!mj) return;
        if (mj.parentNode !== gpuLeftCard) {
          gpuLeftCard.appendChild(mj);
        }
        if (mj.dataset.shellEnhanced !== "1") {
          mj.dataset.shellEnhanced = "1";

          // Hide the legacy Job: <select id="mj-kind"> label wrapper visually while keeping #mj-kind in DOM
          var mjKind = $("mj-kind");
          if (mjKind) {
            if (mjKind.parentElement && mjKind.parentElement.tagName === "LABEL") {
              mjKind.parentElement.classList.add("shell-mj-kind-legacy");
            }
            mjKind.addEventListener("change", syncGpuKindButtons);
            syncGpuKindButtons();
          }

          // Mark redundant intro paragraphs & wrap model licenses paragraph in collapsible <details>
          var ps = Array.prototype.slice.call(mj.querySelectorAll(":scope > p"));
          ps.forEach(function (p) {
            var txt = (p.textContent || "").trim();
            if (
              txt.indexOf("A rented graphics card (L40S GPU)") === 0 ||
              txt.indexOf("Jobs you mark private or 18+ can still run") === 0
            ) {
              p.classList.add("shell-mj-intro-legacy");
            } else if (
              txt.indexOf("3D model files:") !== -1 ||
              txt.indexOf("DINOv3") !== -1 ||
              txt.indexOf("Pixal3D") !== -1
            ) {
              var det = el("details", { class: "shell-gpu-licenses" }, [
                el("summary", { text: "Model licenses & notices" })
              ]);
              p.parentNode.insertBefore(det, p);
              det.appendChild(p);
            } else if (txt.indexOf("Sexual content involving minors") !== -1) {
              p.classList.add("shell-mj-minors-note");
            } else if (p.querySelector("#mj-private") || p.querySelector("#mj-adult")) {
              p.classList.add("shell-mj-flags");
            } else if (p.querySelector("#mj-approve") || p.querySelector("#mj-no")) {
              p.classList.add("shell-mj-approve-row");
            }
          });

          // Move #mj-jobs into right-column Recent jobs card
          var mjJobs = $("mj-jobs");
          if (mjJobs && mjJobs.parentNode !== gpuRecentJobsSlot) {
            gpuRecentJobsSlot.appendChild(mjJobs);
          }

          // Watch #mj-startup for Modal CLI not found banner
          var mjStartup = $("mj-startup");
          if (mjStartup) {
            syncGpuStartupBanner();
            if (window.MutationObserver) {
              new MutationObserver(syncGpuStartupBanner).observe(mjStartup, {
                childList: true,
                characterData: true,
                subtree: true
              });
            }
          }
        }
      }

      [gpuKindChatBtn, gpuKind3dBtn].forEach(function (btn) {
        btn.addEventListener("click", function () {
          var kind = btn.getAttribute("data-mj-kind");
          var sel = $("mj-kind");
          if (sel && kind) {
            sel.value = kind;
            sel.dispatchEvent(new Event("change", { bubbles: true }));
            syncGpuKindButtons();
          }
        });
      });

      // Mount AI setup landing + sub-views into #free-stack and relocate existing panels without losing any IDs
      if (freeStack) {
        // Hide legacy top row ("Free AI Stack"), #stack-intro, and #stack-map shell
        var firstRow = freeStack.querySelector(":scope > .row");
        if (firstRow) firstRow.classList.add("shell-hidden-legacy");
        var stackIntro = $("stack-intro");
        if (stackIntro) stackIntro.classList.add("shell-hidden-legacy");
        if (stackMap) stackMap.classList.add("shell-hidden-legacy");

        // Move existing interactive panels into their sub-views
        var lmPanel = $("local-models-panel");
        if (lmPanel) pcModelsSlot.appendChild(lmPanel);

        var stackModelsDetails = $("stack-models-details");
        if (stackModelsDetails) {
          stackModelsDetails.open = true;
          pcOllamaSlot.appendChild(stackModelsDetails);
        }

        var stackLaneDetails = $("stack-lane-details");
        if (stackLaneDetails) {
          stackLaneDetails.open = true;
          refDrawerWhich.appendChild(stackLaneDetails);
        }

        var stackWords = freeStack.querySelector(".stack-words");
        if (stackWords) {
          stackWords.open = true;
          // Replace 'switchboard' jargon in visible glossary copy
          Array.prototype.slice.call(stackWords.querySelectorAll("li")).forEach(function (li) {
            if (/switchboard/i.test(li.textContent || "")) {
              li.innerHTML = li.innerHTML.replace(/the switchboard program/gi, "the AI router program").replace(/switchboard/gi, "AI router");
            }
          });
          refDrawerWords.appendChild(stackWords);
        }

        keepStackSetupInCloudView();

        var serversCard = $("servers-card");
        var cloudServerCard = $("cloud-server-card");
        if (serversCard) serversSlot.appendChild(serversCard);
        if (cloudServerCard) serversSlot.appendChild(cloudServerCard);

        freeStack.prepend(aiHomeView, pcView, cloudView, gpuView, serversView);
        attachModalJobs();
        setTimeout(attachModalJobs, 0);

        // Protect against ui.html refresh() relocating #stack-setup or late-mounted #modal-jobs
        if (window.MutationObserver) {
          new MutationObserver(function () {
            keepStackSetupInCloudView();
            attachModalJobs();
            syncRouterStartBtn();
          }).observe(freeStack, { childList: true });
        }
      }

      // Sync "Start router" button visibility with #stack-start
      var legacyStackStart = $("stack-start");
      function syncRouterStartBtn() {
        if (!legacyStackStart) {
          routerStartBtn.hidden = true;
          return;
        }
        routerStartBtn.hidden = !!legacyStackStart.hidden;
        routerStartBtn.disabled = !!legacyStackStart.disabled;
      }
      if (legacyStackStart) {
        syncRouterStartBtn();
        if (window.MutationObserver) {
          new MutationObserver(syncRouterStartBtn).observe(legacyStackStart, {
            attributes: true,
            attributeFilter: ["hidden", "disabled"]
          });
        }
      }

      // Sync Auto routing note bar when #lm-override changes
      var lmOverrideSel = $("lm-override");
      function syncAutoRouteLabel() {
        var val = lmOverrideSel ? lmOverrideSel.value : "auto";
        autoRouteVal.textContent = overrideModeLabel(val);
      }
      if (lmOverrideSel) {
        syncAutoRouteLabel();
        lmOverrideSel.addEventListener("change", syncAutoRouteLabel);
      }

      // ==================== 8. Helper Functions & Sync ====================
      function activeAgentObj() {
        var sel = $("bot-select");
        var id = sel ? sel.value : "";
        return shellState.agents.find(function (a) { return a.id === id; }) || null;
      }

      function setAiSubView(subView) {
        shellState.aiSubView = subView || null;
        if (freeStack) {
          freeStack.classList.toggle("gpu-mode", shellState.aiSubView === "gpu");
          freeStack.setAttribute("data-ai-subview", shellState.aiSubView || "home");
        }
        aiHomeView.hidden = !!shellState.aiSubView;
        Object.keys(aiSubViews).forEach(function (key) {
          aiSubViews[key].hidden = shellState.aiSubView !== key;
        });
        if (shellState.aiSubView === "gpu") {
          attachModalJobs();
          syncGpuKindButtons();
          syncGpuStartupBanner();
        } else if (shellState.aiSubView === "cloud") {
          keepStackSetupInCloudView();
        } else if (shellState.aiSubView === "pc") {
          syncLocalAiInfo();
        }
        try { mainEl.scrollTop = 0; } catch (_) {}
        syncChrome();
      }

      function openAiSetup(subView) {
        clickLegacyPanel("free-stack");
        setAiSubView(subView || null);
      }

      function setSideTab(tabName) {
        shellState.activeSideTab = tabName;
        Object.keys(sideTabBtns).forEach(function (k) {
          sideTabBtns[k].classList.toggle("active", k === tabName);
        });
        Object.keys(sidePanes).forEach(function (k) {
          sidePanes[k].hidden = k !== tabName;
        });
        if (tabName === "skills") loadSideSkills();
        else if (tabName === "files") loadSideFiles();
        else if (tabName === "activity") loadSideActivity();
        else if (tabName === "overview") loadOverviewCompactLists();
      }

      function setDetailsOpen(open) {
        shellState.detailsOpen = !!open;
        syncChrome();
      }

      function syncChrome() {
        var p = shellState.panel;
        var isChat = p === "bot-chat";
        var isFiles = FILES_PANELS.indexOf(p) !== -1;
        var isSettings = SETTINGS_PANELS.indexOf(p) !== -1;
        var isAi = p === "free-stack";

        if (isFiles) shellState.lastFilesPanel = p;
        if (isSettings) shellState.lastSettingsPanel = p;

        document.body.classList.toggle("view-chat", isChat);
        document.body.classList.toggle("view-ai-setup", isAi && !shellState.aiSubView);
        document.body.classList.toggle("view-ai-sub", isAi && !!shellState.aiSubView);
        document.body.classList.toggle("view-gpu", isAi && shellState.aiSubView === "gpu");
        document.body.classList.toggle("view-files", isFiles);
        document.body.classList.toggle("view-settings", isSettings);

        filesBar.hidden = !isFiles;
        settingsBar.hidden = !isSettings;

        Array.prototype.slice.call(filesBar.querySelectorAll(".shell-subtab")).forEach(function (b) {
          b.classList.toggle("active", b.getAttribute("data-sub-panel") === p);
        });
        Array.prototype.slice.call(settingsBar.querySelectorAll(".shell-subtab")).forEach(function (b) {
          b.classList.toggle("active", b.getAttribute("data-sub-panel") === p);
        });

        footerAiBtn.classList.toggle("active", isAi);
        footerFilesBtn.classList.toggle("active", isFiles);
        footerSettingsBtn.classList.toggle("active", isSettings);

        detailsToggleBtn.hidden = !isChat;
        detailsToggleBtn.setAttribute("aria-expanded", String(isChat && shellState.detailsOpen));
        agentPanel.hidden = !(isChat && shellState.detailsOpen);
        wsWrap.hidden = !isChat && !isFiles;

        if (isChat) {
          var a = activeAgentObj();
          topbarAvatar.hidden = !a;
          topbarAvatar.textContent = a ? initials(a.name) : "";
          topbarTitle.textContent = a ? a.name : "Agents";
          topbarSub.textContent = a ? plainAiLabel(a) : "";
        } else if (isAi && shellState.aiSubView) {
          topbarAvatar.hidden = true;
          topbarTitle.textContent = "AI setup";
          topbarSub.textContent = "/ " + (AI_SUBVIEW_LABELS[shellState.aiSubView] || "");
        } else {
          topbarAvatar.hidden = true;
          topbarTitle.textContent = PANEL_TITLES[p] || "OSminiAI";
          topbarSub.textContent = "";
        }

        // Update active highlight on Your agents list
        var activeId = ($("bot-select") && $("bot-select").value) || "";
        Array.prototype.slice.call(yourAgentsList.querySelectorAll(".shell-agent-item")).forEach(function (btn) {
          btn.classList.toggle("active", isChat && btn.getAttribute("data-agent-id") === activeId);
        });

        updateNoAiGuide();
      }

      function updateNoAiGuide() {
        var s = shellState.stackStatus;
        if (!s || typeof s !== "object") {
          noAiGuide.hidden = true;
          return;
        }
        var noAiRunning = s.router === false && s.ollama === false;
        var a = activeAgentObj();
        noAiGuide.hidden = !(noAiRunning && usesLocalStackOrOllama(a));
      }

      function applyPrivateFeedConstraint(isPriv, hasAgent) {
        if (isPriv) {
          ovFeedSw.input.checked = false;
          ovFeedSw.input.disabled = true;
          ovFeedSw.row.classList.add("is-disabled");
          ovFeedNote.hidden = false;

          accFeed.checked = false;
          accFeed.disabled = true;
          accFeedRow.classList.add("is-disabled");
          accFeedDesc.textContent = "Off for private agents";
        } else {
          ovFeedSw.input.disabled = !hasAgent;
          ovFeedSw.row.classList.remove("is-disabled");
          ovFeedNote.hidden = true;

          accFeed.disabled = !hasAgent;
          accFeedRow.classList.remove("is-disabled");
          accFeedDesc.textContent = "Include recent Team feed context in replies.";
        }
      }

      function syncAgentPanel() {
        var a = activeAgentObj();
        var isPriv = isAgentPrivate(a);
        panelAgentAvatar.textContent = a ? initials(a.name) : "A";
        panelAgentName.textContent = a ? a.name : "No agent selected";
        panelAgentSub.textContent = a
          ? (isPriv ? "Private · your agent" : "Ready · your agent")
          : "Select an agent";

        overviewDesc.textContent = (a && a.description) ? a.description : "No description set yet.";
        overviewAi.textContent = a ? plainAiLabel(a) : "—";
        overviewToolMode.textContent = a ? toolModeLabel(a.tool_mode) : "—";

        ovEditLink.disabled = !a;
        ovClearBtn.disabled = !a;
        ovShareBtn.disabled = !a;
        ovDeleteBtn.disabled = !a;

        // Sync both Overview quick switches and Access tab controls
        accToolMode.disabled = !a;
        accPrivate.disabled = !a;
        accFiles.disabled = !a;
        ovPrivSw.input.disabled = !a;
        ovFilesSw.input.disabled = !a;

        if (a) {
          accToolMode.value = a.tool_mode || "read-only";
          accPrivate.checked = isPriv;
          accFeed.checked = isPriv ? false : !!a.read_workspace_chat;
          accFiles.checked = !!a.read_workspace_files;

          ovPrivSw.input.checked = isPriv;
          ovFeedSw.input.checked = isPriv ? false : !!a.read_workspace_chat;
          ovFilesSw.input.checked = !!a.read_workspace_files;
        }
        applyPrivateFeedConstraint(isPriv, !!a);
        accStatus.textContent = "";
        ovAccStatus.textContent = "";
        syncComposerMenuState();

        syncChrome();
      }

      function renderSidebarLists() {
        var q = shellState.searchQuery.trim().toLowerCase();
        var activeId = ($("bot-select") && $("bot-select").value) || "";
        var isChat = shellState.panel === "bot-chat";
        var totalShown = 0;

        // 1. Your agents
        var filteredAgents = shellState.agents.filter(function (a) {
          if (!q) return true;
          return (
            String(a.name || "").toLowerCase().indexOf(q) !== -1 ||
            String(a.description || "").toLowerCase().indexOf(q) !== -1 ||
            plainAiLabel(a).toLowerCase().indexOf(q) !== -1
          );
        });
        yourAgentsCount.textContent = String(filteredAgents.length);
        yourAgentsList.replaceChildren();
        if (!filteredAgents.length) {
          yourAgentsList.appendChild(
            el("div", { class: "shell-empty-hint", text: q ? "No matching agents." : "No agents yet." })
          );
        } else {
          filteredAgents.forEach(function (a) {
            totalShown++;
            var item = el("button", {
              type: "button",
              class: "shell-agent-item" + (isChat && a.id === activeId ? " active" : ""),
              "data-agent-id": a.id,
              onclick: function () {
                document.body.classList.remove("sidebar-open");
                if (shellState.panel !== "bot-chat") {
                  clickLegacyPanel("bot-chat");
                }
                var sel = $("bot-select");
                if (sel && sel.value !== a.id) {
                  sel.value = a.id;
                  sel.dispatchEvent(new Event("change", { bubbles: true }));
                }
                syncAgentPanel();
                var inp = $("bot-input");
                if (inp) {
                  try { inp.focus(); } catch (_) {}
                }
              }
            }, [
              el("span", { class: "shell-avatar", text: initials(a.name) }),
              el("span", { class: "shell-agent-meta" }, [
                el("span", { class: "shell-agent-name", text: a.name }),
                el("span", { class: "shell-agent-sub", text: plainAiLabel(a) })
              ]),
              el("span", { class: "shell-status-dot", "aria-hidden": "true" })
            ]);
            yourAgentsList.appendChild(item);
          });
        }

        // 2. Connected agents (from /api/team)
        var connected = [];
        var seen = {};
        var t = shellState.team;
        if (t && t.bots && typeof t.bots === "object") {
          Object.keys(t.bots).forEach(function (botName) {
            seen[botName] = true;
            var latestPost = (t.posts || []).filter(function (p) { return p.bot === botName; }).slice(-1)[0];
            connected.push({
              name: botName,
              sub: latestPost ? (latestPost.needs_you ? "Needs you" : (latestPost.doing || "Connected")) : "External agent",
              needs: !!(latestPost && latestPost.needs_you)
            });
          });
        }
        if (t && Array.isArray(t.reporters)) {
          t.reporters.forEach(function (r) {
            if (!r || !r.agent || seen[r.agent]) return;
            seen[r.agent] = true;
            connected.push({
              name: r.agent,
              sub: r.state || "Status reporter",
              needs: false
            });
          });
        }

        var filteredConnected = connected.filter(function (c) {
          if (!q) return true;
          return (
            c.name.toLowerCase().indexOf(q) !== -1 ||
            String(c.sub || "").toLowerCase().indexOf(q) !== -1
          );
        });
        connectedCount.textContent = String(filteredConnected.length);
        connectedSec.hidden = filteredConnected.length === 0;
        connectedList.replaceChildren();
        filteredConnected.forEach(function (c) {
          totalShown++;
          var item = el("button", {
            type: "button",
            class: "shell-agent-item",
            onclick: function () {
              document.body.classList.remove("sidebar-open");
              focusConnectedAgentInTeam(c.name);
            }
          }, [
            el("span", { class: "shell-avatar external", text: initials(c.name) }),
            el("span", { class: "shell-agent-meta" }, [
              el("span", { class: "shell-agent-name", text: c.name }),
              el("span", { class: "shell-agent-sub", text: c.sub })
            ]),
            el("span", { class: "shell-status-dot" + (c.needs ? " warn" : ""), "aria-hidden": "true" })
          ]);
          connectedList.appendChild(item);
        });

        // 3. Runs (from /api/team)
        var runs = (t && Array.isArray(t.runs)) ? t.runs : [];
        var filteredRuns = runs.filter(function (r) {
          if (!q) return true;
          return (
            String(r.agent || "").toLowerCase().indexOf(q) !== -1 ||
            String(r.task || "").toLowerCase().indexOf(q) !== -1 ||
            String(r.status || "").toLowerCase().indexOf(q) !== -1
          );
        });
        runsCount.textContent = String(filteredRuns.length);
        runsSec.hidden = filteredRuns.length === 0;
        runsList.replaceChildren();
        filteredRuns.forEach(function (r) {
          totalShown++;
          var running = r.status === "running";
          var item = el("button", {
            type: "button",
            class: "shell-agent-item",
            onclick: function () {
              document.body.classList.remove("sidebar-open");
              focusConnectedAgentInTeam(r.agent, true);
            }
          }, [
            el("span", { class: "shell-avatar run", text: initials(r.agent || "R") }),
            el("span", { class: "shell-agent-meta" }, [
              el("span", { class: "shell-agent-name", text: r.agent || "Run" }),
              el("span", { class: "shell-agent-sub", text: (r.status || "run") + (r.task ? " · " + r.task : "") })
            ]),
            el("span", { class: "shell-status-dot" + (running ? "" : " off"), "aria-hidden": "true" })
          ]);
          runsList.appendChild(item);
        });

        searchEmpty.hidden = !(q && totalShown === 0);
      }

      function focusConnectedAgentInTeam(botName, isRun) {
        clickLegacyPanel("team");
        var tries = 0;
        function tryFocus() {
          tries++;
          var search = $("agent-search");
          if (search && search.value) {
            search.value = "";
            search.dispatchEvent(new Event("input", { bubbles: true }));
          }
          var cards = $("team-cards");
          if (cards) {
            var articles = Array.prototype.slice.call(cards.querySelectorAll("article.card"));
            var match = articles.find(function (art) {
              var strong = art.querySelector("strong");
              return strong && strong.textContent.trim() === botName;
            });
            if (match) {
              try { match.scrollIntoView({ behavior: "smooth", block: "center" }); } catch (_) {}
              var input = match.querySelector("form input");
              if (input && !input.disabled) {
                try { input.focus(); } catch (_) {}
              }
              return;
            }
          }
          if (isRun) {
            var runList = $("run-list");
            if (runList) {
              try { runList.scrollIntoView({ behavior: "smooth", block: "center" }); } catch (_) {}
              return;
            }
          }
          if (tries < 12) setTimeout(tryFocus, 180);
        }
        setTimeout(tryFocus, 120);
      }

      async function syncAgents() {
        try {
          var data = await fetchJson("/api/agents");
          if (Array.isArray(data)) {
            shellState.agents = data;
            renderSidebarLists();
            syncAgentPanel();
          }
        } catch (_) {}
      }

      async function syncTeam() {
        try {
          var data = await fetchJson("/api/team");
          if (data && typeof data === "object") {
            shellState.team = data;
            renderSidebarLists();
          }
        } catch (_) {}
      }

      function formatLocalRecFact(rec, fallbackText) {
        if (!rec) return fallbackText;
        if (!rec.supported_locally || !rec.recommended) return "Not practical on this PC";
        var name = rec.recommended.name || "Local model";
        return rec.installed ? (name + " · installed") : "Not installed";
      }

      async function syncLocalModelsSummary() {
        try {
          var pageParams = new URLSearchParams(window.location.search);
          var simParams = new URLSearchParams();
          ["sim_vram_mb", "sim_ram_mb", "sim_gpu", "sim_vendor", "sim_disk_mb"].forEach(function (k) {
            if (pageParams.has(k)) simParams.set(k, pageParams.get(k));
          });
          var url = "/api/local-models/recommendations" + (simParams.toString() ? "?" + simParams.toString() : "");
          var data = await fetchJson(url);
          shellState.localRecs = data;

          pcDlCoding.textContent = formatLocalRecFact(data.coding, "Not installed");
          var comfyRunning = shellState.stackStatus && shellState.stackStatus.comfyui === true;
          if (data.image && data.image.installed && data.image.recommended) {
            pcDlImages.textContent = data.image.recommended.name + " · installed";
          } else if (comfyRunning) {
            pcDlImages.textContent = "ComfyUI · running";
          } else {
            pcDlImages.textContent = formatLocalRecFact(data.image, "Not installed");
          }
          pcDlVideo.textContent = formatLocalRecFact(data.video, "Not installed");
          if (data.override_mode) {
            autoRouteVal.textContent = overrideModeLabel(data.override_mode);
          }
        } catch (_) {
          pcDlCoding.textContent = "See local models";
          pcDlImages.textContent = (shellState.stackStatus && shellState.stackStatus.comfyui) ? "ComfyUI · running" : "Not installed";
          pcDlVideo.textContent = "See local models";
        }
      }

      async function syncLocalAiInfo() {
        try {
          var data = await fetchJson("/api/local-ai/status");
          var info = data.status || data || {};
          if (info.enabled) {
            pcLocalAiState.textContent = "Enabled" + (info.model ? " · model: " + info.model : "") + (info.message ? " — " + info.message : ".");
          } else {
            pcLocalAiState.textContent = "Off. When Ollama is running, optional local AI can suggest snapshot names and one-line summaries.";
          }
        } catch (_) {}
      }

      async function syncStackStatus() {
        try {
          var s = await fetchJson("/api/free-stack/status");
          shellState.stackStatus = s;

          // Status bar pills (AI router, Private chat, ComfyUI)
          if (s.router === true) {
            pillRouter.className = "pill";
            pillRouter.textContent = "AI router · running";
          } else if (s.router === false) {
            pillRouter.className = "pill warn";
            pillRouter.textContent = "AI router · off";
          } else {
            pillRouter.className = "pill off";
            pillRouter.textContent = "AI router · unknown";
          }

          if (s.ollama === true) {
            pillOllama.className = "pill";
            pillOllama.textContent = "Private chat (Ollama) · running";
          } else if (s.ollama === false) {
            pillOllama.className = "pill off";
            pillOllama.textContent = "Private chat (Ollama) · off";
          } else {
            pillOllama.className = "pill off";
            pillOllama.textContent = "Private chat (Ollama) · unknown";
          }

          if (s.comfyui === true) {
            pillComfy.className = "pill";
            pillComfy.textContent = "Images on this PC (ComfyUI) · running";
            pcComfyPill.className = "pill";
            pcComfyPill.textContent = "Running";
            pcComfyNote.textContent = "ComfyUI is running on this PC. Open the ComfyUI app to generate images locally for free.";
          } else if (s.comfyui === false) {
            pillComfy.className = "pill off";
            pillComfy.textContent = "Images on this PC (ComfyUI) · not found";
            pcComfyPill.className = "pill off";
            pcComfyPill.textContent = "Not running";
            pcComfyNote.textContent = "ComfyUI didn't answer. Open ComfyUI if you want to make pictures on this PC, or skip it if you don't need local images.";
          } else {
            pillComfy.className = "pill off";
            pillComfy.textContent = "Images on this PC (ComfyUI) · unknown";
            pcComfyPill.className = "pill off";
            pcComfyPill.textContent = "Unknown";
          }

          // Update Box 1: This PC
          var models = Array.isArray(s.models) ? s.models : [];
          if (s.ollama === true) {
            pcPill.className = "pill shell-box-st";
            pcPill.textContent = "Ready";
            pcDlChat.textContent = "Ollama · " + models.length + (models.length === 1 ? " model" : " models");
          } else if (s.ollama === false) {
            pcPill.className = "pill warn shell-box-st";
            pcPill.textContent = "Ollama off";
            pcDlChat.textContent = "Ollama · off";
          } else {
            pcPill.className = "pill off shell-box-st";
            pcPill.textContent = "Unknown";
            pcDlChat.textContent = "Ollama · unknown";
          }

          // Update Box 2: Free cloud AI (landing box + cloud sub-view, NO 'connected' wording)
          var services = ["Gemini", "Groq", "NVIDIA NIM", "OpenRouter"];
          var savedCount = 0;
          services.forEach(function (svc) {
            var isSaved = !!(s.saved && s.saved[svc]);
            if (isSaved) savedCount++;
            [cloudServiceRows[svc], cloudSubServiceRows[svc]].forEach(function (span) {
              if (!span) return;
              span.textContent = isSaved ? "● Key saved" : "○ No key saved";
              span.className = "shell-service-state " + (isSaved ? "ok" : "no");
            });
          });
          var cloudBadgeText = savedCount + " of 4 keys saved";
          cloudPill.textContent = cloudBadgeText;
          cloudPill.className = "pill shell-box-st" + (savedCount > 0 ? "" : " off");
          cloudSubPill.textContent = cloudBadgeText;
          cloudSubPill.className = "pill" + (savedCount > 0 ? "" : " off");

          syncRouterStartBtn();
          keepStackSetupInCloudView();
          updateNoAiGuide();
        } catch (_) {}
      }

      function renderServersBoxFromList(list) {
        var arr = Array.isArray(list) ? list : [];
        var online = arr.filter(function (x) { return x && x.online; });
        var cloudServers = arr.filter(function (x) {
          if (!x) return false;
          var kind = String(x.kind || x.role || "").toLowerCase();
          return kind.indexOf("cloud") !== -1 || kind.indexOf("oracle") !== -1 || kind === "server";
        });
        if (!arr.length) {
          serversCountDd.textContent = "0 computers";
          serversCloudDd.textContent = "Not set up";
          serversPill.textContent = "Not set up";
          serversPill.className = "pill off shell-box-st";
          return;
        }
        var names = arr.map(function (x) { return x && x.name ? x.name : "Server"; }).slice(0, 3);
        serversCountDd.textContent =
          arr.length + (arr.length === 1 ? " computer" : " computers") +
          (online.length ? " (" + online.length + " online)" : "") +
          (names.length ? " · " + names.join(", ") : "");
        if (cloudServers.length) {
          var cNames = cloudServers.map(function (x) { return x.name || "Cloud server"; }).slice(0, 2);
          serversCloudDd.textContent = cNames.join(", ") + (cloudServers.some(function (x) { return x.online; }) ? " (online)" : " (offline)");
        } else {
          serversCloudDd.textContent = "Not set up";
        }
        serversPill.textContent = online.length ? (online.length + " online") : (arr.length + " saved");
        serversPill.className = "pill shell-box-st" + (online.length ? "" : " off");
      }

      async function syncServersInfo() {
        try {
          var data = await fetchJson("/api/servers");
          shellState.serversInfo = data;
          var list = (data && Array.isArray(data.servers)) ? data.servers : [];
          renderServersBoxFromList(list);
          return;
        } catch (_) {}
        // Fallback: inspect #servers-list if /api/servers was unavailable
        try {
          var ul = $("servers-list");
          if (ul) {
            var items = Array.prototype.slice.call(ul.querySelectorAll("li"))
              .map(function (li) { return (li.textContent || "").trim(); })
              .filter(function (txt) { return txt && !/no servers connected/i.test(txt); });
            if (!items.length) {
              renderServersBoxFromList([]);
            } else {
              var parsed = items.map(function (txt) {
                var parts = txt.split(":");
                return {
                  name: (parts[0] || "Server").trim(),
                  online: /\bonline\b/i.test(txt),
                  kind: /\bcloud\b/i.test(txt) ? "cloud" : "computer"
                };
              });
              renderServersBoxFromList(parsed);
            }
          }
        } catch (_) {}
      }

      async function saveAccessChanges(source) {
        var a = activeAgentObj();
        if (!a) return;

        var toolModeVal = accToolMode.value;
        var privVal = source === "overview" ? ovPrivSw.input.checked : accPrivate.checked;
        var feedVal = privVal ? false : (source === "overview" ? ovFeedSw.input.checked : accFeed.checked);
        var filesVal = source === "overview" ? ovFilesSw.input.checked : accFiles.checked;

        // Keep both Overview and Access tab in immediate sync
        accPrivate.checked = privVal;
        accFeed.checked = feedVal;
        accFiles.checked = filesVal;
        ovPrivSw.input.checked = privVal;
        ovFeedSw.input.checked = feedVal;
        ovFilesSw.input.checked = filesVal;
        applyPrivateFeedConstraint(privVal, true);

        accStatus.textContent = "Saving…";
        ovAccStatus.textContent = "Saving…";
        try {
          var payload = {
            id: a.id,
            name: a.name,
            description: a.description || "",
            system_prompt: a.system_prompt || "",
            base_url: a.base_url || "http://127.0.0.1:4000/v1",
            model: a.model || "reason-smart",
            api_key_env: a.api_key_env || "",
            tool_mode: toolModeVal,
            private: privVal,
            use_local_router: !!a.use_local_router,
            read_workspace_chat: privVal ? false : feedVal,
            read_workspace_files: filesVal
          };
          await fetchJson("/api/agents/" + encodeURIComponent(a.id), {
            method: "PUT",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(payload)
          });
          accStatus.textContent = "Saved";
          ovAccStatus.textContent = "Saved";
          showToast("Access updated");
          clickLegacyPanel("bot-chat");
          await syncAgents();
        } catch (err) {
          var msg = (err && err.message) ? err.message : "Could not save";
          accStatus.textContent = msg;
          ovAccStatus.textContent = msg;
          showToast(msg);
        }
      }

      function openSkillByName(name) {
        clickLegacyPanel("skills");
        var tries = 0;
        function selectSkill() {
          tries++;
          var sl = $("skill-list");
          if (sl) {
            var match = Array.prototype.slice.call(sl.querySelectorAll("button")).find(function (b) {
              return b.textContent.trim() === name;
            });
            if (match) {
              match.click();
              return;
            }
          }
          if (tries < 12) setTimeout(selectSkill, 150);
        }
        setTimeout(selectSkill, 120);
      }

      function openFileByPath(fpath) {
        clickLegacyPanel("files");
        var tries = 0;
        function selectFile() {
          tries++;
          var fl = $("file-list");
          if (fl) {
            var match = Array.prototype.slice.call(fl.querySelectorAll("button")).find(function (b) {
              return b.textContent.trim() === fpath;
            });
            if (match) {
              match.click();
              return;
            }
          }
          if (tries < 12) setTimeout(selectFile, 150);
        }
        setTimeout(selectFile, 120);
      }

      async function fetchWorkspaceFiles() {
        var sParam = "session=" + encodeURIComponent(currentSessionId());
        var seen = {};
        var combined = [];
        var activeA = activeAgentObj();
        var agentList = (activeA && Array.isArray(shellState.agentFiles[activeA.id])) ? shellState.agentFiles[activeA.id] : [];
        agentList.forEach(function (fp) {
          var clean = cleanWorkspacePath(fp);
          if (!clean || seen[clean]) return;
          seen[clean] = true;
          combined.push({ path: clean, fromAgent: true });
        });

        function addEntries(data) {
          var entries = (data && Array.isArray(data.entries)) ? data.entries : (Array.isArray(data) ? data : []);
          entries.forEach(function (e) {
            if (!e || e.is_dir) return;
            var raw = typeof e === "string" ? e : (e.path || e.name || "");
            var clean = cleanWorkspacePath(raw);
            if (!clean || seen[clean]) return;
            seen[clean] = true;
            combined.push({ path: clean, fromAgent: false });
          });
        }

        // Call real OSminiAI workspace listing route GET /v1/vfs?session=<session> first
        var rootData = await fetchFirstOk(["/v1/vfs?" + sParam]);
        addEntries(rootData);
        // Also merge nested workspace files (e.g. media/...) via /v1/vfs/tree if available
        var treeData = await fetchFirstOk(["/v1/vfs/tree?" + sParam]);
        addEntries(treeData);
        return combined;
      }

      async function loadOverviewCompactLists() {
        // Load agent files + workspace files
        try {
          var filesOnly = await fetchWorkspaceFiles();
          ovFilesList.replaceChildren();
          if (!filesOnly.length) {
            ovFilesList.appendChild(el("div", { class: "shell-compact-empty", text: "No files in this workspace yet." }));
          } else {
            filesOnly.slice(0, 4).forEach(function (entry) {
              var fpath = entry.path;
              var label = fpath.split("/").pop() || fpath;
              ovFilesList.appendChild(
                el("button", {
                  type: "button",
                  class: "shell-compact-row",
                  title: fpath,
                  onclick: function () { openFileViewer(fpath); }
                }, [
                  el("span", { class: "shell-compact-name", text: label }),
                  el("span", { class: "shell-compact-meta", text: entry.fromAgent ? "Agent · Open" : "Open" })
                ])
              );
            });
          }
        } catch (_) {}

        // Load up to 3 skills (friendly display names)
        try {
          var sData = await fetchFirstOk(["/v1/skills", "/api/skills"]);
          var list = (sData && Array.isArray(sData.skills)) ? sData.skills : (Array.isArray(sData) ? sData : []);
          ovSkillsList.replaceChildren();
          if (!list.length) {
            ovSkillsList.appendChild(el("div", { class: "shell-compact-empty", text: "No skills installed yet." }));
          } else {
            list.slice(0, 3).forEach(function (sk) {
              var slug = sk.name || String(sk);
              ovSkillsList.appendChild(
                el("button", {
                  type: "button",
                  class: "shell-compact-row",
                  "data-skill-slug": slug,
                  onclick: function () { openSkillByName(slug); }
                }, [
                  el("span", { class: "shell-compact-name", text: formatSkillName(slug) }),
                  el("span", { class: "shell-compact-meta", text: "Run" })
                ])
              );
            });
          }
        } catch (_) {}
      }

      async function loadSideSkills() {
        skillsListBox.replaceChildren(el("div", { class: "shell-empty-hint", text: "Loading skills…" }));
        try {
          var data = await fetchFirstOk(["/v1/skills", "/api/skills"]);
          var list = (data && Array.isArray(data.skills)) ? data.skills : (Array.isArray(data) ? data : []);
          skillsListBox.replaceChildren();
          if (!list.length) {
            skillsListBox.appendChild(el("div", { class: "shell-empty-hint", text: "No skills installed yet." }));
            return;
          }
          list.forEach(function (sk) {
            var slug = sk.name || String(sk);
            var desc = sk.description || "";
            skillsListBox.appendChild(
              el("div", { class: "shell-mini-item" }, [
                el("div", { class: "shell-mini-item-top" }, [
                  el("span", { class: "shell-mini-item-title", text: formatSkillName(slug) })
                ]),
                desc ? el("div", { class: "shell-mini-item-desc", text: desc }) : null,
                el("button", {
                  type: "button",
                  class: "primary",
                  text: "Open & run",
                  onclick: function () { openSkillByName(slug); }
                })
              ])
            );
          });
        } catch (_) {
          skillsListBox.replaceChildren(el("div", { class: "shell-empty-hint", text: "Could not load skills." }));
        }
      }

      async function loadSideFiles() {
        filesListBox.replaceChildren(el("div", { class: "shell-empty-hint", text: "Loading files…" }));
        try {
          var filesOnly = await fetchWorkspaceFiles();
          filesListBox.replaceChildren();
          if (!filesOnly.length) {
            filesListBox.appendChild(el("div", { class: "shell-empty-hint", text: "No files in this workspace yet." }));
            return;
          }
          filesOnly.slice(0, 30).forEach(function (entry) {
            var fpath = entry.path;
            filesListBox.appendChild(
              el("div", { class: "shell-mini-item" }, [
                el("div", { class: "shell-mini-item-top" }, [
                  el("span", { class: "shell-mini-item-title", text: fpath }),
                  entry.fromAgent ? el("span", { class: "pill", text: "Agent" }) : null
                ]),
                el("div", { class: "shell-mini-item-actions" }, [
                  el("button", {
                    type: "button",
                    class: "ghost",
                    text: "Open",
                    onclick: function () { openFileViewer(fpath); }
                  }),
                  el("button", {
                    type: "button",
                    class: "ghost",
                    text: "Save",
                    onclick: function () { downloadWorkspaceFile(fpath); }
                  })
                ])
              ])
            );
          });
        } catch (_) {
          filesListBox.replaceChildren(el("div", { class: "shell-empty-hint", text: "Could not load workspace files." }));
        }
      }

      async function loadSideActivity() {
        activityListBox.replaceChildren(el("div", { class: "shell-empty-hint", text: "Loading activity…" }));
        try {
          var sParam = "session=" + encodeURIComponent(currentSessionId());
          var data = await fetchFirstOk(["/v1/activity?" + sParam + "&limit=20", "/api/activity?" + sParam]);
          var events = (data && Array.isArray(data.events)) ? data.events.slice().reverse() : (Array.isArray(data) ? data : []);
          activityListBox.replaceChildren();
          if (!events.length) {
            activityListBox.appendChild(el("div", { class: "shell-empty-hint", text: "No recent activity yet." }));
            return;
          }
          events.slice(0, 15).forEach(function (ev) {
            activityListBox.appendChild(
              el("div", { class: "shell-mini-item" }, [
                el("div", { class: "shell-mini-item-top" }, [
                  el("span", { class: "pill warn", text: ev.kind || "event" }),
                  el("span", { class: "muted", style: "font-size:11.5px", text: formatRelTime(ev.timestamp_ms) })
                ]),
                el("div", { class: "shell-mini-item-desc", text: ev.message || "" })
              ])
            );
          });
        } catch (_) {
          activityListBox.replaceChildren(el("div", { class: "shell-empty-hint", text: "Could not load activity." }));
        }
      }

      // ==================== 9. Wire Interactions ====================
      mobileMenuBtn.addEventListener("click", function () {
        document.body.classList.toggle("sidebar-open");
      });

      detailsToggleBtn.addEventListener("click", function () {
        setDetailsOpen(!shellState.detailsOpen);
      });
      panelCloseBtn.addEventListener("click", function () {
        setDetailsOpen(false);
      });

      sideTabBar.addEventListener("click", function (ev) {
        var btn = ev.target.closest("button[data-side-tab]");
        if (!btn) return;
        setSideTab(btn.getAttribute("data-side-tab"));
      });

      searchInput.addEventListener("input", function () {
        shellState.searchQuery = searchInput.value || "";
        renderSidebarLists();
      });
      searchInput.addEventListener("keydown", function (ev) {
        if (ev.key === "Escape") {
          searchInput.value = "";
          shellState.searchQuery = "";
          renderSidebarLists();
        }
      });

      footerAiBtn.addEventListener("click", function () {
        document.body.classList.remove("sidebar-open");
        openAiSetup(null);
      });
      footerFilesBtn.addEventListener("click", function () {
        document.body.classList.remove("sidebar-open");
        clickLegacyPanel(shellState.lastFilesPanel || "files");
      });
      footerSettingsBtn.addEventListener("click", function () {
        document.body.classList.remove("sidebar-open");
        clickLegacyPanel(shellState.lastSettingsPanel || "overview");
      });

      // Overview quick buttons & links
      ovEditLink.addEventListener("click", function () {
        setDetailsOpen(true);
        setSideTab("overview");
        advancedDetails.open = true;
        var legacyEdit = $("bot-edit");
        if (legacyEdit) legacyEdit.click();
      });
      ovAccessLink.addEventListener("click", function () {
        setSideTab("access");
      });
      ovAllFilesLink.addEventListener("click", function () {
        clickLegacyPanel("files");
      });
      ovAllSkillsLink.addEventListener("click", function () {
        clickLegacyPanel("skills");
      });
      ovClearBtn.addEventListener("click", function () {
        var legacyClear = $("bot-clear");
        if (legacyClear) legacyClear.click();
      });
      ovShareBtn.addEventListener("click", function () {
        var legacyShare = $("share-chat-btn");
        if (legacyShare) {
          legacyShare.click();
        } else {
          showToast("Save / send is not ready yet.");
        }
      });
      ovDeleteBtn.addEventListener("click", function () {
        var legacyDelete = $("bot-delete");
        if (legacyDelete) legacyDelete.click();
      });

      // Sync legacy #bot-edit, #bot-add, #bot-cancel with Advanced details
      var legacyBotEdit = $("bot-edit");
      if (legacyBotEdit) {
        legacyBotEdit.addEventListener("click", function () {
          setDetailsOpen(true);
          setSideTab("overview");
          advancedDetails.open = true;
        });
      }
      var legacyBotAdd = $("bot-add");
      if (legacyBotAdd) {
        legacyBotAdd.addEventListener("click", function () {
          setDetailsOpen(true);
          setSideTab("overview");
          advancedDetails.open = true;
        });
      }
      var legacyBotCancel = $("bot-cancel");
      if (legacyBotCancel) {
        legacyBotCancel.addEventListener("click", function () {
          advancedDetails.open = false;
        });
      }
      advancedDetails.addEventListener("toggle", function () {
        if (advancedDetails.open && botForm && botForm.hidden) {
          var sel = $("bot-select");
          if (sel && sel.value && legacyBotEdit) {
            legacyBotEdit.click();
          }
        }
      });
      if (botForm && window.MutationObserver) {
        var formObs = new MutationObserver(function () {
          if (botForm.hidden && advancedDetails.open) {
            advancedDetails.open = false;
          }
        });
        formObs.observe(botForm, { attributes: true, attributeFilter: ["hidden"] });
      }

      // Access controls (both Overview quick switches and Access tab)
      [accToolMode, accPrivate, accFeed, accFiles].forEach(function (ctrl) {
        ctrl.addEventListener("change", function () { saveAccessChanges("access"); });
      });
      [ovPrivSw.input, ovFeedSw.input, ovFilesSw.input].forEach(function (ctrl) {
        ctrl.addEventListener("change", function () { saveAccessChanges("overview"); });
      });
      accEditBtn.addEventListener("click", function () {
        setSideTab("overview");
        advancedDetails.open = true;
        if (legacyBotEdit) legacyBotEdit.click();
      });

      openSkillsLibBtn.addEventListener("click", function () { clickLegacyPanel("skills"); });
      openFilesViewBtn.addEventListener("click", function () { clickLegacyPanel("files"); });
      openActivityBtn.addEventListener("click", function () { clickLegacyPanel("activity"); });

      // AI Setup boxes, sub-views, and help cards
      [pcBox, cloudBox, gpuBox, serversBox].forEach(function (box) {
        box.addEventListener("click", function (ev) {
          if (ev.target.closest("button, a, details, summary, input, select")) return;
          var targetSub = box.getAttribute("data-open-subview");
          if (targetSub) setAiSubView(targetSub);
        });
      });

      pcManageBtn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        setAiSubView("pc");
      });
      pcComfyBtn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        setAiSubView("pc");
        setTimeout(function () {
          try { pcComfyCard.scrollIntoView({ behavior: "smooth", block: "center" }); } catch (_) {}
        }, 60);
      });
      cloudManageBtn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        setAiSubView("cloud");
      });
      gpuOpenBtn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        setAiSubView("gpu");
      });
      gpuCostsBtn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        gpuCostsBox.hidden = !gpuCostsBox.hidden;
      });
      serversManageBtn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        setAiSubView("servers");
      });
      serversCopyBtn.addEventListener("click", function (ev) {
        ev.stopPropagation();
        var btn = $("cloud-server-copy");
        if (btn) btn.click();
      });

      [pcBackBtn, cloudBackBtn, gpuBackBtn, serversBackBtn].forEach(function (btn) {
        btn.addEventListener("click", function () {
          setAiSubView(null);
        });
      });

      autoRouteChangeBtn.addEventListener("click", function () {
        setAiSubView("pc");
        setTimeout(function () {
          var sel = $("lm-override");
          if (sel) {
            try { sel.scrollIntoView({ behavior: "smooth", block: "center" }); sel.focus(); } catch (_) {}
          }
        }, 80);
      });

      aiRefreshBtn.addEventListener("click", function () {
        var legacyRef = $("stack-refresh");
        if (legacyRef) legacyRef.click();
        setTimeout(function () {
          syncStackStatus();
          syncServersInfo();
          syncLocalModelsSummary();
          syncLocalAiInfo();
        }, 120);
      });

      copySetupBtn.addEventListener("click", function () {
        var btn = $("stack-copy");
        if (btn) btn.click();
      });
      readMsgBtn.addEventListener("click", function () {
        var promptEl = $("stack-prompt");
        if (readMsgDrawer.hidden && promptEl) {
          readMsgDrawer.textContent = promptEl.textContent || "";
        }
        readMsgDrawer.hidden = !readMsgDrawer.hidden;
        readMsgBtn.textContent = readMsgDrawer.hidden ? "Read message" : "Hide message";
      });
      notebooksToggleBtn.addEventListener("click", function () {
        notebooksDrawer.hidden = !notebooksDrawer.hidden;
      });
      routerStartBtn.addEventListener("click", function () {
        if (legacyStackStart) legacyStackStart.click();
      });
      routerHelpBtn.addEventListener("click", function () {
        routerHelpDrawer.hidden = !routerHelpDrawer.hidden;
      });

      linkWhichAi.addEventListener("click", function () {
        refDrawerWhich.hidden = !refDrawerWhich.hidden;
        if (!refDrawerWhich.hidden) {
          refDrawerWords.hidden = true;
          try { refDrawerWhich.scrollIntoView({ behavior: "smooth", block: "nearest" }); } catch (_) {}
        }
      });
      linkWords.addEventListener("click", function () {
        refDrawerWords.hidden = !refDrawerWords.hidden;
        if (!refDrawerWords.hidden) {
          refDrawerWhich.hidden = true;
          try { refDrawerWords.scrollIntoView({ behavior: "smooth", block: "nearest" }); } catch (_) {}
        }
      });

      var stackRefreshBtn = $("stack-refresh");
      if (stackRefreshBtn) {
        stackRefreshBtn.addEventListener("click", function () {
          setTimeout(function () {
            syncStackStatus();
            syncServersInfo();
            syncLocalModelsSummary();
          }, 150);
        });
      }

      // ==================== 10. New Agent Modal Logic ====================
      function maybeAutoDetectPrivate() {
        if (newPrivateTouched) return;
        var combined = (newNameInput.value || "") + " " + (newPurposeInput.value || "");
        newPrivateInput.checked = SENSITIVE_PRIVATE_RE.test(combined);
      }
      newNameInput.addEventListener("input", maybeAutoDetectPrivate);
      newPurposeInput.addEventListener("input", maybeAutoDetectPrivate);
      newPrivateInput.addEventListener("change", function () {
        newPrivateTouched = true;
      });

      newAgentBtn.addEventListener("click", function () {
        document.body.classList.remove("sidebar-open");
        newNameInput.value = "";
        newPurposeInput.value = "";
        newPrivateInput.checked = false;
        newPrivateTouched = false;
        newStatusEl.textContent = "";
        newSubmitBtn.disabled = false;
        newSubmitBtn.textContent = "Create and start chatting";
        try {
          newAgentDialog.showModal();
          newNameInput.focus();
        } catch (_) {}
      });

      newCancelBtn.addEventListener("click", function () {
        if (newAgentDialog.open) newAgentDialog.close();
      });

      advFullBtn.addEventListener("click", function () {
        if (newAgentDialog.open) newAgentDialog.close();
        clickLegacyPanel("bot-chat");
        setDetailsOpen(true);
        setSideTab("overview");
        advancedDetails.open = true;
        if (legacyBotAdd) legacyBotAdd.click();
      });

      advOutsideBtn.addEventListener("click", function () {
        if (newAgentDialog.open) newAgentDialog.close();
        clickLegacyPanel("team");
        setTimeout(function () {
          var teamAdd = $("team-add");
          if (teamAdd) teamAdd.click();
        }, 80);
      });

      advCodingBtn.addEventListener("click", function () {
        if (newAgentDialog.open) newAgentDialog.close();
        clickLegacyPanel("team");
        setTimeout(function () {
          var agentsArea = $("agents");
          if (agentsArea) agentsArea.hidden = false;
          var coder = $("coder");
          if (coder) {
            try { coder.scrollIntoView({ behavior: "smooth", block: "center" }); } catch (_) {}
          }
          var task = $("agent-task");
          if (task) {
            try { task.focus(); } catch (_) {}
          }
        }, 120);
      });

      newAgentForm.addEventListener("submit", async function (ev) {
        ev.preventDefault();
        var name = newNameInput.value.trim();
        var purpose = newPurposeInput.value.trim();
        if (!name) {
          newNameInput.focus();
          return;
        }
        var isPrivate = !!newPrivateInput.checked;
        newSubmitBtn.disabled = true;
        newSubmitBtn.textContent = "Creating…";
        newStatusEl.textContent = "";
        try {
          var rec = null;
          try {
            rec = await fetchJson("/api/agents/recommend", {
              method: "POST",
              headers: { "Content-Type": "application/json" },
              body: JSON.stringify({
                name: name,
                instructions: purpose,
                privacy: isPrivate ? "private" : "not-private"
              })
            });
          } catch (_) {
            rec = null;
          }

          var recModel = (rec && rec.recommendation && rec.recommendation.model) || "";
          var model = isPrivate
            ? (recModel || "local-private")
            : ((recModel && recModel !== "local-private") ? recModel : "reason-smart");
          var created = await fetchJson("/api/agents", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
              name: name,
              description: purpose.slice(0, 180),
              system_prompt: purpose,
              base_url: "http://127.0.0.1:4000/v1",
              model: model,
              tool_mode: "ask",
              use_local_router: true,
              private: isPrivate,
              read_workspace_chat: false,
              read_workspace_files: false
            })
          });

          if (newAgentDialog.open) newAgentDialog.close();
          showToast("Created agent " + name);

          // Reload agents via legacy bot-chat handler, then select newly created agent
          clickLegacyPanel("bot-chat");
          await syncAgents();

          var createdId = created && created.id;
          if (createdId) {
            var tries = 0;
            function selectCreated() {
              tries++;
              var sel = $("bot-select");
              if (sel) {
                var hasOpt = Array.prototype.slice.call(sel.options).some(function (o) {
                  return o.value === createdId;
                });
                if (hasOpt) {
                  sel.value = createdId;
                  sel.dispatchEvent(new Event("change", { bubbles: true }));
                  syncAgents();
                  var inp = $("bot-input");
                  if (inp) {
                    try { inp.focus(); } catch (_) {}
                  }
                  return;
                }
              }
              if (tries < 20) setTimeout(selectCreated, 100);
            }
            setTimeout(selectCreated, 80);
          }
        } catch (err) {
          newStatusEl.textContent = (err && err.message) ? err.message : "Could not create agent.";
        } finally {
          newSubmitBtn.disabled = false;
          newSubmitBtn.textContent = "Create and start chatting";
        }
      });

      // ==================== 11. Observe Legacy Navigation & Select Changes ====================
      var legacyNavBtns = Array.prototype.slice.call(document.querySelectorAll("nav button[data-panel]"));
      legacyNavBtns.forEach(function (btn) {
        btn.addEventListener("click", function () {
          var panelId = btn.getAttribute("data-panel");
          if (!panelId) return;
          shellState.panel = panelId;
          if (panelId !== "free-stack" && shellState.aiSubView) {
            setAiSubView(null);
          }
          syncChrome();
          if (panelId === "bot-chat") {
            syncAgents();
            syncStackStatus();
            loadOverviewCompactLists();
            scheduleSyncThreadFileCards();
            syncInlineApprovals();
            if (shellState.activeSideTab === "skills") loadSideSkills();
            else if (shellState.activeSideTab === "files") loadSideFiles();
            else if (shellState.activeSideTab === "activity") loadSideActivity();
          } else if (panelId === "free-stack") {
            syncStackStatus();
            syncServersInfo();
            syncLocalModelsSummary();
          } else if (panelId === "team") {
            syncTeam();
          }
        });
      });

      var botSelectEl = $("bot-select");
      if (botSelectEl) {
        botSelectEl.addEventListener("change", function () {
          closeChatDock();
          syncAgentPanel();
          loadOverviewCompactLists();
          scheduleSyncThreadFileCards();
          syncInlineApprovals();
          if (shellState.activeSideTab === "files") loadSideFiles();
        });
        if (window.MutationObserver) {
          var obs = new MutationObserver(function () {
            syncAgents();
          });
          obs.observe(botSelectEl, { childList: true });
        }
      }

      if (sessionSelect) {
        sessionSelect.addEventListener("change", function () {
          loadOverviewCompactLists();
          if (shellState.activeSideTab === "files") loadSideFiles();
          if (shellState.activeSideTab === "activity") loadSideActivity();
        });
      }

      // ==================== 12. Hash Routing & Initial View ====================
      function routeHash(hash, fallbackToChat) {
        var clean = String(hash || "").replace(/^#/, "").toLowerCase();
        if (!clean) {
          if (fallbackToChat) clickLegacyPanel("bot-chat");
          return;
        }
        if (clean === "team") {
          clickLegacyPanel("team");
        } else if (clean === "agents") {
          clickLegacyPanel("team");
          var agentsEl = $("agents");
          if (agentsEl) {
            agentsEl.hidden = false;
            try { agentsEl.scrollIntoView(); } catch (_) {}
          }
        } else if (clean === "free-stack" || clean === "ai-setup") {
          openAiSetup(null);
        } else if (clean === "this-pc" || clean === "local-models") {
          openAiSetup("pc");
        } else if (clean === "free-cloud") {
          openAiSetup("cloud");
        } else if (clean === "rented-gpu") {
          openAiSetup("gpu");
        } else if (clean === "servers") {
          openAiSetup("servers");
        } else if (clean === "files") {
          clickLegacyPanel("files");
        } else if (clean === "snapshots") {
          clickLegacyPanel("snapshots");
        } else if (clean === "skills") {
          clickLegacyPanel("skills");
        } else if (clean === "tools") {
          clickLegacyPanel("tools");
        } else if (clean === "adapters") {
          clickLegacyPanel("adapters");
        } else if (clean === "overview" || clean === "settings") {
          clickLegacyPanel("overview");
        } else if (clean === "activity") {
          clickLegacyPanel("activity");
        } else if (clean === "bot-chat" || clean === "chat") {
          clickLegacyPanel("bot-chat");
        } else if (fallbackToChat) {
          clickLegacyPanel("bot-chat");
        }
      }

      window.addEventListener("hashchange", function () {
        routeHash(window.location.hash, false);
      });

      // Mark shell ready, then activate initial view and load data
      document.body.classList.add("shell-ready");
      routeHash(window.location.hash, true);

      syncAgents();
      syncTeam();
      syncStackStatus();
      syncServersInfo();
      syncLocalModelsSummary();
      loadOverviewCompactLists();
      scheduleSyncThreadFileCards();
      syncInlineApprovals();

      // Background refresh to keep sidebar, approvals & status boxes fresh
      setInterval(function () {
        if (document.hidden) return;
        syncTeam();
        if (shellState.panel === "bot-chat") {
          syncInlineApprovals();
        }
        if (shellState.panel === "bot-chat" || shellState.panel === "free-stack") {
          syncStackStatus();
        }
        if (shellState.panel === "free-stack") {
          syncServersInfo();
        }
      }, 3000);
    } catch (_) {
      // Never throw unhandled errors on startup
    }
  }

  ready(initShell);
})();
