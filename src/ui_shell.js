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
    if (agent.use_local_router) return "Auto";
    if (agent.private || agent.model === "local-private") return "Private · this PC";
    if (agent.model === "reason-fast") return "Free cloud · Quick answers";
    if (agent.model === "reason-smart" || agent.model === "reason-deep") {
      return "Free cloud · Writing and planning";
    }
    return agent.model || "Custom AI";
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

  function clickLegacyPanel(panelId) {
    var btn = document.querySelector('nav button[data-panel="' + panelId + '"]');
    if (btn) btn.click();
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

  function initShell() {
    try {
      if (document.body.classList.contains("shell-ready")) return;

      var layout = document.querySelector(".layout");
      var mainEl = document.querySelector("main");
      if (!layout || !mainEl) return;

      var shellState = {
        panel: "bot-chat",
        gpuViewOpen: false,
        detailsOpen: window.innerWidth > 960,
        activeSideTab: "overview",
        agents: [],
        team: null,
        stackStatus: null,
        serversInfo: null,
        searchQuery: "",
        lastFilesPanel: "files",
        lastSettingsPanel: "overview"
      };

      // ==================== 1. Build Sidebar ====================
      var newAgentBtn = el("button", {
        type: "button",
        id: "shell-btn-new-agent",
        class: "primary",
        text: "+ New agent"
      });
      var searchInput = el("input", {
        type: "search",
        id: "shell-sidebar-search",
        placeholder: "Search agents & runs…",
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
        "data-shell-nav": "ai-setup",
        text: "AI setup"
      });
      var footerFilesBtn = el("button", {
        type: "button",
        class: "shell-footer-btn",
        "data-shell-nav": "files",
        text: "Files & undo"
      });
      var footerSettingsBtn = el("button", {
        type: "button",
        class: "shell-footer-btn",
        "data-shell-nav": "settings",
        text: "Settings"
      });

      var sidebar = el("aside", { id: "shell-sidebar", "aria-label": "OSminiAI navigation" }, [
        el("div", { class: "shell-brand" }, [
          el("div", { class: "shell-brand-left" }, [
            el("div", { class: "mark", "aria-hidden": "true" }),
            el("div", null, [
              el("div", { class: "shell-brand-name", text: "OSminiAI" }),
              el("div", { class: "shell-brand-sub", text: "Local · this PC" })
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
      var topbarTitle = el("div", { id: "shell-topbar-title", text: "OSminiAI" });
      var topbarBadge = el("span", { id: "shell-topbar-badge", class: "pill off" });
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
        el("div", { class: "shell-topbar-left" }, [mobileMenuBtn, topbarTitle, topbarBadge]),
        topbarRight
      ]);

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
      var panelAgentName = el("h2", { id: "shell-panel-agent-name", text: "Agent" });
      var panelAgentAi = el("span", { class: "pill off", id: "shell-panel-agent-ai", text: "" });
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

      // Overview pane
      var overviewDesc = el("div", { class: "shell-kv-value", id: "shell-ov-desc", text: "No description set yet." });
      var overviewAi = el("div", { class: "shell-kv-value", id: "shell-ov-ai", text: "—" });
      var ovEditBtn = el("button", { type: "button", class: "primary", text: "Edit" });
      var ovClearBtn = el("button", { type: "button", class: "ghost", text: "Clear chat" });
      var ovDeleteBtn = el("button", { type: "button", class: "danger", text: "Delete" });

      var advancedDetails = el("details", { id: "shell-agent-advanced" }, [
        el("summary", { text: "Advanced settings" })
      ]);

      var botForm = $("bot-form");
      var agentWordsWrap = $("agent-words-wrap");
      if (botForm) advancedDetails.appendChild(botForm);
      if (agentWordsWrap) advancedDetails.appendChild(agentWordsWrap);

      var paneOverview = el("div", { class: "shell-panel-pane", "data-side-pane": "overview" }, [
        el("div", { class: "shell-kv" }, [
          el("div", { class: "shell-kv-label", text: "What it's for" }),
          overviewDesc
        ]),
        el("div", { class: "shell-kv" }, [
          el("div", { class: "shell-kv-label", text: "AI it uses" }),
          overviewAi
        ]),
        el("div", { class: "shell-panel-actions" }, [ovEditBtn, ovClearBtn, ovDeleteBtn]),
        advancedDetails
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
      var accFiles = el("input", { type: "checkbox", id: "shell-acc-files" });
      var accStatus = el("div", { class: "muted", id: "shell-acc-status", style: "font-size:12.5px" });
      var accEditBtn = el("button", { type: "button", class: "ghost", text: "Edit full settings" });

      var paneAccess = el("div", { class: "shell-panel-pane", "data-side-pane": "access", hidden: true }, [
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
          el("label", { class: "shell-access-toggle" }, [
            accFeed,
            el("div", null, [
              el("span", { text: "Share Team chat" }),
              el("small", { text: "Include recent Team feed context in replies." })
            ])
          ]),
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
      var paneSkills = el("div", { class: "shell-panel-pane", "data-side-pane": "skills", hidden: true }, [
        skillsListBox,
        openSkillsLibBtn
      ]);

      // Files pane
      var filesListBox = el("div", { class: "shell-mini-list", id: "shell-side-files" });
      var openFilesViewBtn = el("button", { type: "button", class: "ghost", text: "Open Files & undo" });
      var paneFiles = el("div", { class: "shell-panel-pane", "data-side-pane": "files", hidden: true }, [
        filesListBox,
        openFilesViewBtn
      ]);

      // Activity pane
      var activityListBox = el("div", { class: "shell-mini-list", id: "shell-side-activity" });
      var openActivityBtn = el("button", { type: "button", class: "ghost", text: "Open full Live activity" });
      var paneActivity = el("div", { class: "shell-panel-pane", "data-side-pane": "activity", hidden: true }, [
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
          el("div", { class: "shell-panel-head-info" }, [
            panelAgentName,
            el("div", { class: "shell-panel-head-sub" }, [panelAgentAi])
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
            openAiSetup(false);
          }
        })
      ]);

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

        var threadEl = $("bot-thread");
        var chatCard = threadEl ? threadEl.closest(".card") : null;
        if (chatCard) {
          chatCard.classList.add("shell-chat-card");
          botChat.insertBefore(noAiGuide, chatCard);
        } else {
          botChat.prepend(noAiGuide);
        }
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

      // ==================== 7. Build AI Setup 4-Box Grid & GPU Sub-View ====================
      var freeStack = $("free-stack");
      var stackMap = $("stack-map");

      var pcPill = el("span", { class: "pill off", text: "Checking…" });
      var pcStat = el("div", { class: "shell-ai-stat", text: "Checking Ollama…" });
      var pcModelsSummary = el("p", { text: "Private chat (Ollama) and local images (ComfyUI). Free, stays on this PC." });
      var pcManageBtn = el("button", { type: "button", class: "primary", text: "Manage local models" });

      var cloudPill = el("span", { class: "pill off", text: "0 of 4 keys saved" });
      var cloudServiceRows = {};
      var cloudServiceList = el("div", { class: "shell-service-list" });
      ["Gemini", "Groq", "NVIDIA NIM", "OpenRouter"].forEach(function (svc) {
        var stateSpan = el("span", { class: "shell-service-state off", text: "Not connected" });
        cloudServiceRows[svc] = stateSpan;
        cloudServiceList.appendChild(
          el("div", { class: "shell-service-row" }, [
            el("span", { class: "shell-service-name", text: svc }),
            stateSpan
          ])
        );
      });
      var cloudCopyBtn = el("button", { type: "button", class: "ghost", text: "Copy setup message" });

      var gpuCostsBox = el("div", { class: "shell-modal-costs-box", hidden: true }, [
        el("p", null, [
          "Modal requires a ",
          el("a", { href: "https://modal.com/docs/guide/gpu", target: "_blank", rel: "noopener", text: "payment method" }),
          " to use its graphics cards. Starter includes $30/month credit, then about $1.99/hr billed by the second (including startup and a minute or two after). ",
          el("a", { href: "https://modal.com/pricing", target: "_blank", rel: "noopener", text: "Modal pricing" }),
          "."
        ])
      ]);
      var gpuOpenBtn = el("button", { type: "button", class: "warn", text: "Open rented GPU jobs" });
      var gpuCostsBtn = el("button", { type: "button", class: "ghost", text: "Modal costs" });

      var serversCountStat = el("div", { class: "shell-ai-stat", text: "0 servers connected" });
      var serversManageBtn = el("button", { type: "button", class: "ghost", text: "Manage servers" });
      var serversCopyBtn = el("button", { type: "button", class: "ghost", text: "Copy cloud server setup message" });

      var aiBoxes = el("div", { id: "shell-ai-boxes" }, [
        // Box 1: This PC
        el("div", { class: "shell-ai-box box-pc" }, [
          el("div", { class: "shell-ai-box-head" }, [el("h3", { text: "This PC" }), pcPill]),
          el("div", { class: "shell-ai-box-body" }, [pcStat, pcModelsSummary]),
          el("div", { class: "shell-ai-box-actions" }, [pcManageBtn])
        ]),
        // Box 2: Free cloud AI
        el("div", { class: "shell-ai-box" }, [
          el("div", { class: "shell-ai-box-head" }, [el("h3", { text: "Free cloud AI" }), cloudPill]),
          el("div", { class: "shell-ai-box-body" }, [
            cloudServiceList,
            el("p", { text: "Online services that answer within free limits. Another connected service takes over if one fails." })
          ]),
          el("div", { class: "shell-ai-box-actions" }, [cloudCopyBtn])
        ]),
        // Box 3: Rented GPU jobs
        el("div", { class: "shell-ai-box box-gpu" }, [
          el("div", { class: "shell-ai-box-head" }, [
            el("h3", { text: "Rented GPU jobs" }),
            el("span", { class: "pill warn", text: "Paid · Modal" })
          ]),
          el("div", { class: "shell-ai-box-body" }, [
            el("p", { text: "On-demand cloud graphics card for heavy jobs — separate from agent chat." }),
            el("ul", { class: "shell-gpu-facts" }, [
              el("li", { text: "Jobs: Big-model chat & Picture to 3D" }),
              el("li", { text: "Cost: $30 monthly credit, then about $1.99/hr (payment method needed)" }),
              el("li", { text: "Asks your OK before every job" })
            ]),
            gpuCostsBox
          ]),
          el("div", { class: "shell-ai-box-actions" }, [gpuOpenBtn, gpuCostsBtn])
        ]),
        // Box 4: Servers & other computers
        el("div", { class: "shell-ai-box" }, [
          el("div", { class: "shell-ai-box-head" }, [
            el("h3", { text: "Servers & other computers" }),
            el("span", { class: "pill off", text: "Optional" })
          ]),
          el("div", { class: "shell-ai-box-body" }, [
            serversCountStat,
            el("p", { text: "Oracle Always Free ($0) or your own linked computers to keep agents running while this PC is off." })
          ]),
          el("div", { class: "shell-ai-box-actions" }, [serversManageBtn, serversCopyBtn])
        ])
      ]);

      var privacyCallout = el("p", {
        class: "shell-privacy-callout",
        text: "Private, personal or adult work: use only this PC (Ollama or local models). Online services and rented GPUs leave this PC."
      });

      var gpuBackBtn = el("button", {
        type: "button",
        id: "shell-gpu-back",
        class: "ghost",
        text: "← AI setup"
      });
      var gpuView = el("div", { id: "shell-gpu-view", hidden: true }, [
        el("div", { class: "shell-gpu-header" }, [
          gpuBackBtn,
          el("h1", { text: "Rented GPU jobs" }),
          el("span", { class: "pill warn", text: "Paid · Modal" })
        ])
      ]);

      if (stackMap) {
        // Hide old diagram / workstation / places / redundant headings inside #stack-map
        Array.prototype.slice.call(stackMap.children).forEach(function (child) {
          var txt = (child.textContent || "").trim();
          if (
            child.matches(".flow, .flow-down, .workstation, .places") ||
            (child.tagName === "H2" && txt === "How it connects") ||
            (child.tagName === "P" && (
              txt.indexOf("How an agent's chat message travels") !== -1 ||
              txt.indexOf("Private, personal or adult work:") === 0
            ))
          ) {
            child.classList.add("shell-hidden-legacy");
          }
        });
        var stackKeysEl = $("stack-keys");
        if (stackKeysEl && stackKeysEl.closest("details")) {
          stackKeysEl.closest("details").classList.add("shell-hidden-legacy");
        }

        var stackNext = $("stack-next");
        if (stackNext && stackNext.parentNode === stackMap) {
          stackNext.after(aiBoxes, privacyCallout);
        } else {
          stackMap.prepend(aiBoxes, privacyCallout);
        }
      }

      function attachModalJobs() {
        var mj = $("modal-jobs");
        if (mj && mj.parentNode !== gpuView) {
          gpuView.appendChild(mj);
        }
      }

      if (freeStack) {
        freeStack.prepend(gpuView);
        attachModalJobs();
        setTimeout(attachModalJobs, 0);
      }

      // ==================== 8. Helper Functions & Sync ====================
      function activeAgentObj() {
        var sel = $("bot-select");
        var id = sel ? sel.value : "";
        return shellState.agents.find(function (a) { return a.id === id; }) || null;
      }

      function setGpuView(open) {
        shellState.gpuViewOpen = !!open;
        if (freeStack) freeStack.classList.toggle("gpu-mode", shellState.gpuViewOpen);
        gpuView.hidden = !shellState.gpuViewOpen;
        attachModalJobs();
        syncChrome();
      }

      function openAiSetup(openGpu) {
        shellState.gpuViewOpen = !!openGpu;
        clickLegacyPanel("free-stack");
        setGpuView(!!openGpu);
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
        document.body.classList.toggle("view-ai-setup", isAi && !shellState.gpuViewOpen);
        document.body.classList.toggle("view-gpu", isAi && shellState.gpuViewOpen);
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

        if (isChat) {
          var a = activeAgentObj();
          topbarTitle.textContent = a ? a.name : "Agents";
          var aiText = a ? plainAiLabel(a) : "";
          topbarBadge.textContent = aiText;
          topbarBadge.className = "pill" + (a && (a.private || a.model === "local-private") ? "" : " off");
        } else if (isAi && shellState.gpuViewOpen) {
          topbarTitle.textContent = "Rented GPU jobs";
          topbarBadge.textContent = "Paid · Modal";
          topbarBadge.className = "pill warn";
        } else {
          topbarTitle.textContent = PANEL_TITLES[p] || "OSminiAI";
          topbarBadge.textContent = "";
          topbarBadge.className = "pill off";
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

      function syncAgentPanel() {
        var a = activeAgentObj();
        panelAgentName.textContent = a ? a.name : "No agent selected";
        var aiLabel = a ? plainAiLabel(a) : "";
        panelAgentAi.textContent = aiLabel;
        panelAgentAi.hidden = !aiLabel;
        panelAgentAi.className = "pill" + (a && (a.private || a.model === "local-private") ? "" : " off");

        overviewDesc.textContent = (a && a.description) ? a.description : "No description set yet.";
        if (a) {
          var detail = aiLabel;
          if (a.model && detail !== a.model) detail += " (" + a.model + ")";
          overviewAi.textContent = detail;
        } else {
          overviewAi.textContent = "—";
        }

        ovEditBtn.disabled = !a;
        ovClearBtn.disabled = !a;
        ovDeleteBtn.disabled = !a;

        // Sync Access controls
        accToolMode.disabled = !a;
        accPrivate.disabled = !a;
        accFeed.disabled = !a;
        accFiles.disabled = !a;
        if (a) {
          accToolMode.value = a.tool_mode || "read-only";
          accPrivate.checked = !!a.private;
          accFeed.checked = !!a.read_workspace_chat;
          accFiles.checked = !!a.read_workspace_files;
        }
        accStatus.textContent = "";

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

      async function syncStackStatus() {
        try {
          var s = await fetchJson("/api/free-stack/status");
          shellState.stackStatus = s;

          // Update Box 1: This PC
          if (s.ollama === true) {
            pcPill.className = "pill";
            pcPill.textContent = "Ollama running";
          } else if (s.ollama === false) {
            pcPill.className = "pill warn";
            pcPill.textContent = "Ollama off";
          } else {
            pcPill.className = "pill off";
            pcPill.textContent = "Unknown";
          }
          var models = Array.isArray(s.models) ? s.models : [];
          if (s.ollama === true) {
            pcStat.textContent = models.length
              ? models.length + (models.length === 1 ? " local model ready" : " local models ready")
              : "No chat models downloaded yet";
            pcModelsSummary.textContent = models.length
              ? "Downloaded: " + models.slice(0, 3).join(", ") + (models.length > 3 ? " +" + (models.length - 3) + " more" : "")
              : "Ollama is running on this PC. Install a recommended model below to chat privately.";
          } else {
            pcStat.textContent = s.ollama === false ? "Ollama is not running" : "Status unknown";
            pcModelsSummary.textContent = "Private chat (Ollama) & images (ComfyUI). Free and stays on this PC.";
          }

          // Update Box 2: Free cloud AI
          var services = ["Gemini", "Groq", "NVIDIA NIM", "OpenRouter"];
          var savedCount = 0;
          services.forEach(function (svc) {
            var isSaved = !!(s.saved && s.saved[svc]);
            if (isSaved) savedCount++;
            var span = cloudServiceRows[svc];
            if (span) {
              span.textContent = isSaved ? "Key saved" : "Not connected";
              span.className = "shell-service-state " + (isSaved ? "saved" : "off");
            }
          });
          cloudPill.textContent = savedCount + " of 4 keys saved";
          cloudPill.className = "pill" + (savedCount > 0 ? "" : " off");

          updateNoAiGuide();
        } catch (_) {}
      }

      async function syncServersInfo() {
        try {
          var data = await fetchJson("/api/servers");
          shellState.serversInfo = data;
          var list = (data && Array.isArray(data.servers)) ? data.servers : [];
          var online = list.filter(function (x) { return x && x.online; }).length;
          if (!list.length) {
            serversCountStat.textContent = "0 servers connected";
          } else {
            serversCountStat.textContent = list.length + (list.length === 1 ? " server connected" : " servers connected") +
              (online ? " (" + online + " online)" : "");
          }
        } catch (_) {}
      }

      async function saveAccessChanges() {
        var a = activeAgentObj();
        if (!a) return;
        accStatus.textContent = "Saving…";
        try {
          var payload = {
            id: a.id,
            name: a.name,
            description: a.description || "",
            system_prompt: a.system_prompt || "",
            base_url: a.base_url || "http://127.0.0.1:4000/v1",
            model: a.model || "reason-smart",
            api_key_env: a.api_key_env || "",
            tool_mode: accToolMode.value,
            private: accPrivate.checked,
            use_local_router: !!a.use_local_router,
            read_workspace_chat: accFeed.checked,
            read_workspace_files: accFiles.checked
          };
          await fetchJson("/api/agents/" + encodeURIComponent(a.id), {
            method: "PUT",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(payload)
          });
          accStatus.textContent = "Saved";
          showToast("Access updated");
          clickLegacyPanel("bot-chat");
          await syncAgents();
        } catch (err) {
          accStatus.textContent = err && err.message ? err.message : "Could not save";
          showToast(accStatus.textContent);
        }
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
            var name = sk.name || String(sk);
            var desc = sk.description || "";
            skillsListBox.appendChild(
              el("div", { class: "shell-mini-item" }, [
                el("div", { class: "shell-mini-item-top" }, [
                  el("span", { class: "shell-mini-item-title", text: name })
                ]),
                desc ? el("div", { class: "shell-mini-item-desc", text: desc }) : null,
                el("button", {
                  type: "button",
                  class: "primary",
                  text: "Open & run",
                  onclick: function () {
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
          var sParam = "session=" + encodeURIComponent(currentSessionId());
          var data = await fetchFirstOk(["/v1/vfs/tree?" + sParam, "/api/vfs/list?" + sParam]);
          var entries = (data && Array.isArray(data.entries)) ? data.entries : (Array.isArray(data) ? data : []);
          var filesOnly = entries.filter(function (e) { return e && !e.is_dir; });
          filesListBox.replaceChildren();
          if (!filesOnly.length) {
            filesListBox.appendChild(el("div", { class: "shell-empty-hint", text: "No files in this workspace yet." }));
            return;
          }
          filesOnly.slice(0, 30).forEach(function (entry) {
            var fpath = entry.path || entry.name || String(entry);
            filesListBox.appendChild(
              el("div", { class: "shell-mini-item" }, [
                el("div", { class: "shell-mini-item-top" }, [
                  el("span", { class: "shell-mini-item-title", text: fpath })
                ]),
                el("button", {
                  type: "button",
                  class: "ghost",
                  text: "Open file",
                  onclick: function () {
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
                })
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
        openAiSetup(false);
      });
      footerFilesBtn.addEventListener("click", function () {
        document.body.classList.remove("sidebar-open");
        clickLegacyPanel(shellState.lastFilesPanel || "files");
      });
      footerSettingsBtn.addEventListener("click", function () {
        document.body.classList.remove("sidebar-open");
        clickLegacyPanel(shellState.lastSettingsPanel || "overview");
      });

      // Overview quick buttons
      ovEditBtn.addEventListener("click", function () {
        setDetailsOpen(true);
        setSideTab("overview");
        advancedDetails.open = true;
        var legacyEdit = $("bot-edit");
        if (legacyEdit) legacyEdit.click();
      });
      ovClearBtn.addEventListener("click", function () {
        var legacyClear = $("bot-clear");
        if (legacyClear) legacyClear.click();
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

      // Access controls
      [accToolMode, accPrivate, accFeed, accFiles].forEach(function (ctrl) {
        ctrl.addEventListener("change", saveAccessChanges);
      });
      accEditBtn.addEventListener("click", function () {
        setSideTab("overview");
        advancedDetails.open = true;
        if (legacyBotEdit) legacyBotEdit.click();
      });

      openSkillsLibBtn.addEventListener("click", function () { clickLegacyPanel("skills"); });
      openFilesViewBtn.addEventListener("click", function () { clickLegacyPanel("files"); });
      openActivityBtn.addEventListener("click", function () { clickLegacyPanel("activity"); });

      // AI Setup box buttons
      pcManageBtn.addEventListener("click", function () {
        var details = $("stack-models-details");
        if (details) details.open = true;
        var lm = $("local-models-panel");
        if (lm) {
          try { lm.scrollIntoView({ behavior: "smooth", block: "start" }); } catch (_) {}
        }
      });
      cloudCopyBtn.addEventListener("click", function () {
        var btn = $("stack-copy");
        if (btn) btn.click();
      });
      gpuOpenBtn.addEventListener("click", function () {
        setGpuView(true);
      });
      gpuBackBtn.addEventListener("click", function () {
        setGpuView(false);
      });
      gpuCostsBtn.addEventListener("click", function () {
        gpuCostsBox.hidden = !gpuCostsBox.hidden;
      });
      serversManageBtn.addEventListener("click", function () {
        var target = $("servers-card") || $("cloud-server-card");
        if (target) {
          try { target.scrollIntoView({ behavior: "smooth", block: "start" }); } catch (_) {}
        }
      });
      serversCopyBtn.addEventListener("click", function () {
        var btn = $("cloud-server-copy");
        if (btn) btn.click();
      });

      var stackRefreshBtn = $("stack-refresh");
      if (stackRefreshBtn) {
        stackRefreshBtn.addEventListener("click", function () {
          setTimeout(syncStackStatus, 150);
          setTimeout(syncServersInfo, 150);
        });
      }

      // ==================== 10. New Agent Modal Logic ====================
      newAgentBtn.addEventListener("click", function () {
        document.body.classList.remove("sidebar-open");
        newNameInput.value = "";
        newPurposeInput.value = "";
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
        newSubmitBtn.disabled = true;
        newSubmitBtn.textContent = "Creating…";
        newStatusEl.textContent = "";
        try {
          var rec = null;
          try {
            rec = await fetchJson("/api/agents/recommend", {
              method: "POST",
              headers: { "Content-Type": "application/json" },
              body: JSON.stringify({ name: name, instructions: purpose })
            });
          } catch (_) {
            rec = null;
          }

          var model = (rec && rec.recommendation && rec.recommendation.model) || "reason-smart";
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
              private: Boolean(rec && rec.recommendation && rec.recommendation.model === "local-private"),
              read_workspace_chat: true,
              read_workspace_files: true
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
          if (panelId !== "free-stack" && shellState.gpuViewOpen) {
            shellState.gpuViewOpen = false;
            if (freeStack) freeStack.classList.remove("gpu-mode");
            gpuView.hidden = true;
          }
          syncChrome();
          if (panelId === "bot-chat") {
            syncAgents();
            syncStackStatus();
            if (shellState.activeSideTab === "skills") loadSideSkills();
            else if (shellState.activeSideTab === "files") loadSideFiles();
            else if (shellState.activeSideTab === "activity") loadSideActivity();
          } else if (panelId === "free-stack") {
            syncStackStatus();
            syncServersInfo();
          } else if (panelId === "team") {
            syncTeam();
          }
        });
      });

      var botSelectEl = $("bot-select");
      if (botSelectEl) {
        botSelectEl.addEventListener("change", function () {
          syncAgentPanel();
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
          openAiSetup(false);
        } else if (clean === "rented-gpu") {
          openAiSetup(true);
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

      // Background refresh to keep sidebar & status boxes fresh
      setInterval(function () {
        if (document.hidden) return;
        syncTeam();
        if (shellState.panel === "bot-chat" || shellState.panel === "free-stack") {
          syncStackStatus();
        }
        if (shellState.panel === "free-stack") {
          syncServersInfo();
        }
      }, 6000);
    } catch (_) {
      // Never throw unhandled errors on startup
    }
  }

  ready(initShell);
})();
