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
        lastSettingsPanel: "overview"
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
        var hideIt = !txt || txt === "updates" || txt === "up to date";
        updatePillEl.classList.toggle("shell-update-hidden", hideIt);
      }
      if (updatePillEl) {
        syncUpdatePillVisibility();
        if (window.MutationObserver) {
          new MutationObserver(syncUpdatePillVisibility).observe(updatePillEl, {
            childList: true,
            characterData: true,
            subtree: true,
            attributes: true,
            attributeFilter: ["class"]
          });
        }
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
          new MutationObserver(tagThreadMessages).observe(botThreadEl, { childList: true });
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
      var cloudPill = el("span", { class: "pill off shell-box-st", text: "0 of 4 connected" });
      var cloudServiceRows = {};
      var cloudSubServiceRows = {};
      var cloudServiceList = el("div", { class: "shell-service-list" });
      var cloudSubServiceList = el("div", { class: "shell-service-list shell-sub-service-list" });
      ["Gemini", "Groq", "NVIDIA NIM", "OpenRouter"].forEach(function (svc) {
        var stateSpan = el("span", { class: "shell-service-state no", text: "○ Not connected" });
        cloudServiceRows[svc] = stateSpan;
        cloudServiceList.appendChild(
          el("div", { class: "shell-service-row" }, [
            el("span", { class: "shell-service-name", text: svc }),
            stateSpan
          ])
        );
        var subStateSpan = el("span", { class: "shell-service-state no", text: "○ Not connected" });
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
      var serversManageBtn = el("button", { type: "button", id: "shell-open-servers", class: "primary", text: "Manage servers" });
      var serversCopyBtn = el("button", { type: "button", class: "ghost", text: "Copy cloud server setup message" });

      var serversBox = el("div", { class: "shell-ai-box", "data-open-subview": "servers" }, [
        el("h3", { text: "Servers & other computers" }),
        el("span", { class: "pill off shell-box-st", text: "Optional" }),
        el("p", { text: "Keep agents running while this PC is off, and move files between your computers over your private link." }),
        el("dl", { class: "shell-box-dl" }, [
          el("dt", { text: "Cloud server" }), el("dd", { text: "Oracle Always Free, $0" }),
          el("dt", { text: "Connected" }), serversCountDd
        ]),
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
        pcLocalAiCard
      ]);

      // --- Sub-view 2: Free cloud AI (#shell-cloud-view) ---
      var cloudBackBtn = el("button", { type: "button", id: "shell-cloud-back", class: "shell-back-btn", text: "← AI setup" });
      var cloudSubPill = el("span", { class: "pill off", text: "0 of 4 connected" });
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

      function syncAgentPanel() {
        var a = activeAgentObj();
        panelAgentAvatar.textContent = a ? initials(a.name) : "A";
        panelAgentName.textContent = a ? a.name : "No agent selected";
        panelAgentSub.textContent = a
          ? (a.private ? "Private · your agent" : "Ready · your agent")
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
        accFeed.disabled = !a;
        accFiles.disabled = !a;
        ovPrivSw.input.disabled = !a;
        ovFeedSw.input.disabled = !a;
        ovFilesSw.input.disabled = !a;

        if (a) {
          accToolMode.value = a.tool_mode || "read-only";
          accPrivate.checked = !!a.private;
          accFeed.checked = !!a.read_workspace_chat;
          accFiles.checked = !!a.read_workspace_files;

          ovPrivSw.input.checked = !!a.private;
          ovFeedSw.input.checked = !!a.read_workspace_chat;
          ovFilesSw.input.checked = !!a.read_workspace_files;
        }
        accStatus.textContent = "";
        ovAccStatus.textContent = "";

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

          // Update Box 2: Free cloud AI (landing box + cloud sub-view, NO 'not tested')
          var services = ["Gemini", "Groq", "NVIDIA NIM", "OpenRouter"];
          var savedCount = 0;
          services.forEach(function (svc) {
            var isSaved = !!(s.saved && s.saved[svc]);
            if (isSaved) savedCount++;
            [cloudServiceRows[svc], cloudSubServiceRows[svc]].forEach(function (span) {
              if (!span) return;
              span.textContent = isSaved ? "● Key saved" : "○ Not connected";
              span.className = "shell-service-state " + (isSaved ? "ok" : "no");
            });
          });
          var cloudBadgeText = savedCount + " of 4 connected";
          cloudPill.textContent = cloudBadgeText;
          cloudPill.className = "pill shell-box-st" + (savedCount > 0 ? "" : " off");
          cloudSubPill.textContent = cloudBadgeText;
          cloudSubPill.className = "pill" + (savedCount > 0 ? "" : " off");

          syncRouterStartBtn();
          keepStackSetupInCloudView();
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
            serversCountDd.textContent = "0 computers";
          } else {
            serversCountDd.textContent = list.length + (list.length === 1 ? " computer" : " computers") +
              (online ? " (" + online + " online)" : "");
          }
        } catch (_) {}
      }

      async function saveAccessChanges(source) {
        var a = activeAgentObj();
        if (!a) return;

        var toolModeVal = accToolMode.value;
        var privVal = source === "overview" ? ovPrivSw.input.checked : accPrivate.checked;
        var feedVal = source === "overview" ? ovFeedSw.input.checked : accFeed.checked;
        var filesVal = source === "overview" ? ovFilesSw.input.checked : accFiles.checked;

        // Keep both Overview and Access tab in immediate sync
        accPrivate.checked = privVal;
        accFeed.checked = feedVal;
        accFiles.checked = filesVal;
        ovPrivSw.input.checked = privVal;
        ovFeedSw.input.checked = feedVal;
        ovFilesSw.input.checked = filesVal;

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
            read_workspace_chat: feedVal,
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

      async function loadOverviewCompactLists() {
        // Load up to 3 recent workspace files
        try {
          var sParam = "session=" + encodeURIComponent(currentSessionId());
          var fData = await fetchFirstOk(["/v1/vfs/tree?" + sParam, "/api/vfs/list?" + sParam]);
          var entries = (fData && Array.isArray(fData.entries)) ? fData.entries : (Array.isArray(fData) ? fData : []);
          var filesOnly = entries.filter(function (e) { return e && !e.is_dir; });
          ovFilesList.replaceChildren();
          if (!filesOnly.length) {
            ovFilesList.appendChild(el("div", { class: "shell-compact-empty", text: "No files in this workspace yet." }));
          } else {
            filesOnly.slice(0, 3).forEach(function (entry) {
              var fpath = entry.path || entry.name || String(entry);
              var label = fpath.split("/").pop() || fpath;
              ovFilesList.appendChild(
                el("button", {
                  type: "button",
                  class: "shell-compact-row",
                  title: fpath,
                  onclick: function () { openFileByPath(fpath); }
                }, [
                  el("span", { class: "shell-compact-name", text: label }),
                  el("span", { class: "shell-compact-meta", text: "Open" })
                ])
              );
            });
          }
        } catch (_) {}

        // Load up to 3 skills
        try {
          var sData = await fetchFirstOk(["/v1/skills", "/api/skills"]);
          var list = (sData && Array.isArray(sData.skills)) ? sData.skills : (Array.isArray(sData) ? sData : []);
          ovSkillsList.replaceChildren();
          if (!list.length) {
            ovSkillsList.appendChild(el("div", { class: "shell-compact-empty", text: "No skills installed yet." }));
          } else {
            list.slice(0, 3).forEach(function (sk) {
              var name = sk.name || String(sk);
              ovSkillsList.appendChild(
                el("button", {
                  type: "button",
                  class: "shell-compact-row",
                  onclick: function () { openSkillByName(name); }
                }, [
                  el("span", { class: "shell-compact-name", text: name }),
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
                  onclick: function () { openSkillByName(name); }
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
                  onclick: function () { openFileByPath(fpath); }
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
          if (panelId !== "free-stack" && shellState.aiSubView) {
            setAiSubView(null);
          }
          syncChrome();
          if (panelId === "bot-chat") {
            syncAgents();
            syncStackStatus();
            loadOverviewCompactLists();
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
          syncAgentPanel();
          loadOverviewCompactLists();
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
