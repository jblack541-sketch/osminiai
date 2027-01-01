/* Watch screen: see what every agent is doing. Self-contained module. */
(function () {
  "use strict";
  if (window.__osminiaiWatch) return;
  window.__osminiaiWatch = true;

  var POLL_MS = 1500;
  var FRAME_MS = 1000;
  var state = { open: false, cards: [], expanded: null, details: false, timer: null, frameTimer: null, lastFrame: {}, confirmStop: null, busyAction: false };

  function h(tag, attrs, children) {
    var e = document.createElement(tag);
    attrs = attrs || {};
    Object.keys(attrs).forEach(function (k) {
      if (k === "text") e.textContent = attrs[k];
      else if (k === "class") e.className = attrs[k];
      else if (k.slice(0, 2) === "on") e.addEventListener(k.slice(2), attrs[k]);
      else if (attrs[k] === false || attrs[k] == null) return;
      else e.setAttribute(k, attrs[k] === true ? "" : attrs[k]);
    });
    (children || []).forEach(function (c) { if (c) e.appendChild(typeof c === "string" ? document.createTextNode(c) : c); });
    return e;
  }
  function $(id) { return document.getElementById(id); }
  async function getJson(url, opts) {
    var res = await fetch(url, opts);
    var text = await res.text();
    var data = {};
    try { data = text ? JSON.parse(text) : {}; } catch (_) { data = { error: text }; }
    if (!res.ok) throw new Error(data.error || ("Request failed: " + res.status));
    return data;
  }
  var STATUS = { idle: "Idle", working: "Working", waiting: "Waiting on you", error: "Problem" };
  function kindLabel(c) {
    if (c.kind === "team") return "Team bot";
    if (c.kind === "connected") return "Connected app";
    return c.private ? "Your agent · private" : "Your agent";
  }
  function plainError(text) {
    var t = String(text || "");
    if (/provider URL|ECONNREFUSED|connect|reach|timed out|timeout/i.test(t)) return "Couldn't reach this agent's AI. Check AI setup.";
    if (/401|403|key/i.test(t)) return "This agent's AI didn't accept the saved key. Check AI setup.";
    if (/429/.test(t)) return "This agent's AI is busy right now. Try again in a moment.";
    return t;
  }
  function timeAgo(ms) {
    if (!ms) return "";
    var s = Math.max(0, Math.round((Date.now() - ms) / 1000));
    if (s < 5) return "just now";
    if (s < 60) return s + "s ago";
    if (s < 3600) return Math.round(s / 60) + " min ago";
    return Math.round(s / 3600) + " h ago";
  }

  // ---------- Layout ----------
  var view, grid, detailBox, detailsBox, summary, navBtn;

  function buildView() {
    if (view) return;
    view = h("section", { id: "watch-view", "aria-label": "Watch", hidden: true }, [
      h("div", { class: "watch-head" }, [
        h("div", {}, [
          h("h1", { text: "Watch" }),
          h("p", { class: "watch-lead", text: "See what each agent is doing right now. Click an agent to see more." })
        ]),
        h("div", { class: "watch-head-right" }, [
          h("span", { id: "watch-summary", class: "watch-summary", role: "status" }),
          h("button", { type: "button", class: "watch-btn", id: "watch-details-toggle", text: "Details", "aria-expanded": "false", onclick: function () { toggleDetails(); } })
        ])
      ]),
      h("div", { id: "watch-grid", class: "watch-grid" }),
      h("div", { id: "watch-detail", class: "watch-detail", hidden: true }),
      h("div", { id: "watch-details", class: "watch-details", hidden: true })
    ]);
    var main = document.querySelector("main");
    main.appendChild(view);
    grid = $("watch-grid");
    detailBox = $("watch-detail");
    detailsBox = $("watch-details");
    summary = $("watch-summary");
  }

  function addNavButton() {
    if (navBtn && navBtn.isConnected) return;
    var footer = document.querySelector(".shell-sidebar-footer");
    if (!footer) return;
    navBtn = h("button", { type: "button", class: "shell-footer-btn", id: "watch-nav", "data-watch-nav": "watch" }, [
      h("span", { class: "shell-nav-ic", "aria-hidden": "true", text: "◉" }),
      h("span", { text: "Watch" }),
      h("span", { class: "watch-nav-badge", id: "watch-nav-badge", hidden: true })
    ]);
    navBtn.addEventListener("click", function () { openWatch(false); });
    footer.insertBefore(navBtn, footer.firstChild);
  }

  function setOthersInert(on) {
    var main = document.querySelector("main");
    Array.prototype.forEach.call(main.children, function (child) {
      if (child === view) return;
      if (on) {
        if (!child.hasAttribute("data-watch-prev-hidden")) child.setAttribute("data-watch-prev-hidden", child.hidden ? "1" : "0");
        child.hidden = true;
      } else if (child.hasAttribute("data-watch-prev-hidden")) {
        child.hidden = child.getAttribute("data-watch-prev-hidden") === "1";
        child.removeAttribute("data-watch-prev-hidden");
      }
    });
  }

  function openWatch(details) {
    buildView();
    state.open = true;
    state.details = !!details;
    document.body.classList.add("watch-open");
    view.hidden = false;
    document.dispatchEvent(new Event("osminiai-watch-open"));
    setOthersInert(true);
    if (navBtn) navBtn.classList.add("active");
    var dock = $("shell-chat-dock");
    if (dock && !dock.hidden) { dock.setAttribute("data-watch-hid", "1"); dock.hidden = true; }
    document.querySelectorAll(".shell-footer-btn.active").forEach(function (b) { if (b !== navBtn) b.classList.remove("active"); });
    var title = $("shell-topbar-title");
    if (title) title.textContent = "Watch";
    keepTitle();
    if (location.hash !== "#watch") history.replaceState(null, "", "#watch");
    renderDetails();
    refresh();
    startTimers();
  }

  function closeWatch() {
    if (!state.open) return;
    state.open = false;
    state.expanded = null;
    state.confirmStop = null;
    document.body.classList.remove("watch-open");
    if (view) view.hidden = true;
    document.dispatchEvent(new Event("osminiai-watch-close"));
    setOthersInert(false);
    var dock = $("shell-chat-dock");
    if (dock && dock.hasAttribute("data-watch-hid")) { dock.hidden = false; dock.removeAttribute("data-watch-hid"); }
    if (navBtn) navBtn.classList.remove("active");
    stopTimers();
  }

  function keepTitle() {
    var title = $("shell-topbar-title");
    if (!title || title.__watchObserved || !window.MutationObserver) return;
    title.__watchObserved = true;
    new MutationObserver(function () {
      if (state.open && title.textContent !== "Watch") title.textContent = "Watch";
    }).observe(title, { childList: true, characterData: true, subtree: true });
  }

  function startTimers() {
    stopTimers();
    state.timer = setInterval(function () { if (!document.hidden) refresh(); }, POLL_MS);
    state.frameTimer = setInterval(function () { if (!document.hidden) refreshFrames(); }, FRAME_MS);
  }
  function stopTimers() {
    if (state.timer) clearInterval(state.timer);
    if (state.frameTimer) clearInterval(state.frameTimer);
    state.timer = state.frameTimer = null;
  }
  document.addEventListener("visibilitychange", function () {
    if (!document.hidden && state.open) { refresh(); refreshFrames(); }
  });

  // Leave Watch when the user picks anything else in the sidebar or settings tabs.
  document.addEventListener("click", function (ev) {
    var t = ev.target;
    if (!t || !t.closest) return;
    var activityLink = t.closest('[data-panel="activity"], [data-sub-panel="activity"]');
    if (activityLink) {
      ev.preventDefault();
      ev.stopPropagation();
      setTimeout(function () { openWatch(true); }, 0);
      return;
    }
    if (!state.open) return;
    if (t.closest("#watch-view") || t.closest("#watch-nav")) return;
    var nav = t.closest("#shell-sidebar button, #shell-sidebar a, .shell-subtab, nav button[data-panel], #shell-topbar button");
    if (nav) closeWatch();
  }, true);

  window.addEventListener("hashchange", function () {
    var clean = String(location.hash || "").replace(/^#/, "").toLowerCase();
    if (clean === "watch") openWatch(false);
    else if (clean === "activity") openWatch(true);
    else if (state.open) closeWatch();
  });

  // ---------- Data ----------
  async function refresh() {
    if (!state.open) return;
    if (state.details) renderDetails();
    try {
      var data = await getJson("/api/watch");
      state.cards = data.agents || [];
      state.desktopMs = data.desktop_picture_ms || 0;
      render();
    } catch (e) {
      if (summary) summary.textContent = "Can't reach OSminiAI right now.";
    }
    updateBadge();
  }

  async function updateBadge() {
    var badge = $("watch-nav-badge");
    if (!badge) return;
    try {
      var data = state.open ? { agents: state.cards } : await getJson("/api/watch");
      var waiting = (data.agents || []).filter(function (c) { return c.status === "waiting"; }).length;
      var working = (data.agents || []).filter(function (c) { return c.status === "working"; }).length;
      if (waiting) { badge.hidden = false; badge.textContent = String(waiting); badge.className = "watch-nav-badge waiting"; badge.title = waiting + " waiting on you"; }
      else if (working) { badge.hidden = false; badge.textContent = String(working); badge.className = "watch-nav-badge working"; badge.title = working + " working"; }
      else badge.hidden = true;
    } catch (_) {}
  }

  function refreshFrames() {
    if (!state.open || document.hidden) return;
    document.querySelectorAll("#watch-view img[data-screen]").forEach(function (img) {
      var url = img.getAttribute("data-screen");
      var probe = new Image();
      probe.onload = function () {
        if (probe.naturalWidth > 0) { img.src = probe.src; img.hidden = false; var ph = img.parentNode && img.parentNode.querySelector(".watch-screen-empty"); if (ph) ph.hidden = true; }
      };
      probe.src = url + (url.indexOf("?") >= 0 ? "&" : "?") + "t=" + Date.now();
    });
  }

  // ---------- Rendering ----------
  function statusPill(c) {
    var label = STATUS[c.status] || "Idle";
    if (c.status === "idle" && c.stopped) label = "Stopped";
    return h("span", { class: "watch-status watch-status-" + (c.status || "idle"), text: label });
  }

  function screenBox(c, big) {
    if (!c.screen || !c.screen.url) return null;
    var page = c.screen.page ? String(c.screen.page).replace(/^https?:\/\//, "").split("/")[0] : "";
    var img = h("img", { "data-screen": c.screen.url, alt: "Live view of " + c.name + "'s browser", hidden: true });
    return h("div", { class: "watch-screen" + (big ? " big" : "") }, [
      img,
      h("div", { class: "watch-screen-empty", text: "Waiting for the browser picture…" }),
      h("div", { class: "watch-screen-caption", text: (c.screen.kind === "desktop" ? "Desktop" : "Browser") + (page ? " · " + page : "") })
    ]);
  }

  function approvalBox(c, ap) {
    var box = h("div", { class: "watch-approval" }, [h("div", { class: "watch-approval-text", text: ap.text || "Needs your OK" })]);
    if (ap.kind === "agent") {
      var allow = h("button", { type: "button", class: "watch-btn primary", text: "Allow", onclick: function (ev) { ev.stopPropagation(); decide(c, ap, true, box); } });
      var deny = h("button", { type: "button", class: "watch-btn", text: "Deny", onclick: function (ev) { ev.stopPropagation(); decide(c, ap, false, box); } });
      box.appendChild(h("div", { class: "watch-approval-actions" }, [allow, deny]));
    } else {
      box.appendChild(h("div", { class: "watch-muted", text: "Answer this in Team." }));
    }
    return box;
  }

  async function decide(c, ap, approve, box) {
    box.querySelectorAll("button").forEach(function (b) { b.disabled = true; });
    try {
      await getJson("/api/agents/" + encodeURIComponent(c.id) + "/approve", {
        method: "POST", headers: { "content-type": "application/json" },
        body: JSON.stringify({ approval_id: ap.approval_id, approve: approve })
      });
    } catch (e) {
      box.appendChild(h("div", { class: "watch-error", text: e.message }));
    }
    refresh();
  }

  function stepList(steps, limit) {
    var list = h("ol", { class: "watch-steps" });
    var arr = (steps || []).slice();
    if (limit && arr.length > limit) arr = arr.slice(arr.length - limit);
    if (!arr.length) list.appendChild(h("li", { class: "watch-muted", text: "No steps yet." }));
    arr.forEach(function (s) {
      list.appendChild(h("li", { class: s.ok === false ? "failed" : "", text: s.text || "" }));
    });
    return list;
  }

  function card(c) {
    var el = h("article", { class: "watch-card watch-" + (c.status || "idle"), tabindex: "0", role: "button", "data-watch-card": c.id, "aria-label": c.name + ", " + (STATUS[c.status] || "Idle") }, [
      h("div", { class: "watch-card-head" }, [
        h("div", { class: "watch-avatar", text: (c.name || "A").trim().charAt(0).toUpperCase() }),
        h("div", { class: "watch-card-title" }, [h("div", { class: "watch-name", text: c.name }), h("div", { class: "watch-kind", text: kindLabel(c) })]),
        statusPill(c)
      ]),
      h("div", { class: "watch-task", text: c.task ? c.task : "Nothing yet." })
    ]);
    if (c.error && c.status === "error") el.appendChild(h("div", { class: "watch-error", text: plainError(c.error) }));
    var sb = screenBox(c, false);
    if (sb) el.appendChild(sb);
    (c.approvals || []).forEach(function (ap) { el.appendChild(approvalBox(c, ap)); });
    el.appendChild(stepList(c.steps, 3));
    el.addEventListener("click", function () { state.expanded = c.id; state.confirmStop = null; render(); });
    el.addEventListener("keydown", function (ev) { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); el.click(); } });
    return el;
  }

  function openChat(c) {
    closeWatch();
    var sel = $("bot-agent") || document.querySelector("#bot-chat select");
    var btn = document.querySelector('nav button[data-panel="bot-chat"]');
    if (btn) btn.click();
    var item = document.querySelector('#shell-sidebar [data-agent-id="' + (window.CSS && CSS.escape ? CSS.escape(c.id) : c.id) + '"]');
    if (item) { item.click(); return; }
    if (sel) { sel.value = c.id; sel.dispatchEvent(new Event("change", { bubbles: true })); }
  }

  async function stopAgent(c, box) {
    try {
      if (c.kind === "connected") {
        await getJson("/api/companion/runs/" + encodeURIComponent(c.run_id) + "/stop", { method: "POST" });
      } else {
        await getJson("/api/watch/agents/" + encodeURIComponent(c.id) + "/stop", {
          method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ confirm: true })
        });
      }
    } catch (e) {
      box.appendChild(h("div", { class: "watch-error", text: e.message }));
    }
    state.confirmStop = null;
    refresh();
  }

  function renderDetail(c) {
    detailBox.replaceChildren();
    var head = h("div", { class: "watch-detail-head" }, [
      h("button", { type: "button", class: "watch-btn", text: "← All agents", onclick: function () { state.expanded = null; state.confirmStop = null; render(); } }),
      h("div", { class: "watch-avatar", text: (c.name || "A").trim().charAt(0).toUpperCase() }),
      h("div", { class: "watch-card-title" }, [h("h2", { text: c.name }), h("div", { class: "watch-kind", text: kindLabel(c) })]),
      statusPill(c)
    ]);
    var actions = h("div", { class: "watch-detail-actions" });
    if (c.can_open_chat) actions.appendChild(h("button", { type: "button", class: "watch-btn", text: "Open chat", onclick: function () { openChat(c); } }));
    if (c.can_stop) {
      if (state.confirmStop === c.id) {
        actions.appendChild(h("span", { class: "watch-confirm", text: "Stop " + c.name + "?" }));
        actions.appendChild(h("button", { type: "button", class: "watch-btn danger", text: "Yes, stop", onclick: function () { stopAgent(c, actions); } }));
        actions.appendChild(h("button", { type: "button", class: "watch-btn", text: "Keep going", onclick: function () { state.confirmStop = null; render(); } }));
      } else {
        actions.appendChild(h("button", { type: "button", class: "watch-btn danger", text: "Stop", onclick: function () { state.confirmStop = c.id; render(); } }));
      }
    }
    head.appendChild(actions);
    detailBox.appendChild(head);
    detailBox.appendChild(h("div", { class: "watch-task big", text: c.task ? "Current task: " + c.task : "Nothing yet." }));
    if (c.error && c.status === "error") detailBox.appendChild(h("div", { class: "watch-error", text: plainError(c.error) }));
    (c.approvals || []).forEach(function (ap) { detailBox.appendChild(approvalBox(c, ap)); });
    var body = h("div", { class: "watch-detail-body" });
    var sb = screenBox(c, true);
    if (sb) body.appendChild(sb);
    body.appendChild(h("div", { class: "watch-detail-steps" }, [h("h3", { text: "Steps" }), stepList(c.steps, 0)]));
    detailBox.appendChild(body);
  }

  function render() {
    if (!view) return;
    var cards = state.cards;
    var order = { waiting: 0, error: 1, working: 2, idle: 3 };
    cards = cards.slice().sort(function (a, b) { return (order[a.status] || 0) - (order[b.status] || 0); });
    var counts = { working: 0, waiting: 0, error: 0 };
    cards.forEach(function (c) { if (counts[c.status] != null) counts[c.status]++; });
    summary.textContent = cards.length + (cards.length === 1 ? " agent" : " agents") + " · " + counts.working + " working · " + counts.waiting + " waiting on you" + (counts.error ? " · " + counts.error + " with a problem" : "");
    var expanded = state.expanded && cards.filter(function (c) { return c.id === state.expanded; })[0];
    if (expanded) {
      grid.hidden = true;
      detailBox.hidden = false;
      // Keep the confirm prompt and focus stable: rebuild only when content changes.
      var sig = JSON.stringify(expanded) + "|" + state.confirmStop;
      if (detailBox.getAttribute("data-sig") !== sig) { renderDetail(expanded); detailBox.setAttribute("data-sig", sig); refreshFrames(); }
      return;
    }
    detailBox.hidden = true;
    detailBox.removeAttribute("data-sig");
    grid.hidden = false;
    var sig2 = JSON.stringify(cards);
    if (grid.getAttribute("data-sig") === sig2) return;
    grid.setAttribute("data-sig", sig2);
    grid.replaceChildren();
    if (!cards.length) grid.appendChild(h("div", { class: "watch-muted", text: "No agents yet. Make an agent and it will show up here." }));
    cards.forEach(function (c) { grid.appendChild(card(c)); });
    refreshFrames();
  }

  // ---------- Details (raw activity log for power users) ----------
  function toggleDetails() { state.details = !state.details; renderDetails(); }
  var detailsBusy = false, detailsSignature;
  async function renderDetails() {
    var btn = $("watch-details-toggle");
    if (!detailsBox) return;
    detailsBox.hidden = !state.details;
    if (btn) { btn.setAttribute("aria-expanded", state.details ? "true" : "false"); btn.classList.toggle("active", state.details); }
    if (!state.open || !state.details || detailsBusy) return;
    detailsBusy = true;
    try {
      var sel = $("session");
      var s = sel && sel.value ? "session=" + encodeURIComponent(sel.value) + "&" : "";
      var data = await getJson("/api/activity?" + s + "limit=80");
      if (!state.open || !state.details) return;
      var signature = JSON.stringify([data.events, data.tasks, data.memory]);
      if (signature === detailsSignature) return;
      detailsBox.replaceChildren(h("h3", { text: "Details: raw activity log" }), h("p", { class: "watch-muted", text: "Every event OSminiAI recorded, with its technical name. The cards above say the same things in plain words." }));
      var feed = h("div", { class: "watch-raw-feed", id: "watch-raw-feed" });
      detailsBox.appendChild(feed);
      (data.events || []).slice().reverse().forEach(function (event) {
        feed.appendChild(h("div", { class: "watch-raw-row" }, [
          h("span", { class: "watch-raw-kind", text: event.kind }),
          h("span", { text: event.message }),
          h("span", { class: "watch-muted", text: new Date(event.timestamp_ms).toLocaleTimeString() + (event.session ? " · " + event.session : "") })
        ]));
      });
      if (!(data.events || []).length) feed.appendChild(h("div", { class: "watch-muted", text: "No events yet." }));
      var extra = h("div", { class: "watch-raw-extra" });
      var tasks = (data.tasks || []).map(function (t) { return t.name + " · " + t.status; });
      extra.appendChild(h("div", {}, [h("strong", { text: "Tasks: " }), tasks.length ? tasks.join("; ") : "none"]));
      var mem = (data.memory || []).map(function (m) { return (m.key || m.name || "") + (m.value ? " = " + (typeof m.value === "string" ? m.value : JSON.stringify(m.value)) : ""); });
      extra.appendChild(h("div", {}, [h("strong", { text: "Shared memory: " }), mem.length ? mem.join("; ") : "none"]));
      detailsBox.appendChild(extra);
      detailsSignature = signature;
    } catch (e) {
      if (!detailsSignature) detailsBox.replaceChildren(h("div", { class: "watch-error", text: e.message }));
    } finally {
      detailsBusy = false;
    }
  }

  function boot() {
    buildView();
    addNavButton();
    // The sidebar is built by the shell script; retry briefly if it isn't there yet.
    var tries = 0;
    var t = setInterval(function () { addNavButton(); if ((navBtn && navBtn.isConnected) || ++tries > 20) clearInterval(t); }, 250);
    // Old "Live activity" entry now opens Watch.
    document.querySelectorAll('[data-panel="activity"]').forEach(function (b) { b.textContent = "Watch"; });
    var clean = String(location.hash || "").replace(/^#/, "").toLowerCase();
    if (clean === "watch" || clean === "activity") {
      var reopen = function () {
        var now = String(location.hash || "").replace(/^#/, "").toLowerCase();
        if (now === clean && !state.open) openWatch(clean === "activity");
      };
      reopen();
      if (document.readyState !== "complete") window.addEventListener("load", function () { setTimeout(reopen, 0); });
      setTimeout(reopen, 600);
      setTimeout(reopen, 1800);
    }
    setInterval(function () { if (!state.open && !document.hidden) updateBadge(); }, 5000);
    updateBadge();
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot); else boot();
})();
