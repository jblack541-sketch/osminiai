// Save, Download and Send actions across Agents, Team, Workspace files and Run outputs.
(() => {
  const SHARE_API = "/api/share";
  const MAX_WEB_SHARE = 25 * 1024 * 1024;
  const FORMAT_LABELS = {
    md: "Markdown (.md)",
    txt: "Plain text (.txt)",
    code: "Code file",
    json: "JSON (.json)",
    original: "Original file",
  };

  function formatBytes(n) {
    if (n == null || Number.isNaN(Number(n))) return "";
    const units = ["B", "KiB", "MiB", "GiB"];
    let v = Number(n), i = 0;
    while (v >= 1024 && i < units.length - 1) { v /= 1024; i++; }
    return (i === 0 ? v : v.toFixed(v < 10 ? 1 : 0)) + " " + units[i];
  }

  function newRequestId() {
    if (window.crypto && typeof crypto.randomUUID === "function") return crypto.randomUUID();
    return "share-" + Date.now() + "-" + Math.random().toString(36).slice(2, 10);
  }

  function downloadUrl(source, format, allowKeyFiles) {
    let url = SHARE_API + "/download?source=" + encodeURIComponent(JSON.stringify(source));
    if (format && format !== "original") url += "&format=" + encodeURIComponent(format);
    if (allowKeyFiles) url += "&allow_key_files=1";
    return url;
  }

  function previewUrl(source, format) {
    let url = SHARE_API + "/preview?source=" + encodeURIComponent(JSON.stringify(source));
    if (format && format !== "original") url += "&format=" + encodeURIComponent(format);
    return url;
  }

  function canWebShare(size) {
    return typeof navigator !== "undefined"
      && typeof navigator.share === "function"
      && typeof navigator.canShare === "function"
      && (size == null || size <= MAX_WEB_SHARE);
  }

  // Files that may hold passwords or keys are allowed, but only after the person sees a warning and clicks once more.
  function confirmKeyFiles(warning) {
    return new Promise((resolve) => {
      const dlg = makeDialog("share-key-dialog");
      dlg.innerHTML = "";
      const title = document.createElement("h3");
      title.textContent = "Check before continuing";
      const warn = document.createElement("div");
      warn.className = "share-warn-item";
      warn.textContent = warning;
      const row = document.createElement("div");
      row.className = "row";
      row.style.marginTop = "12px";
      const go = document.createElement("button");
      go.type = "button";
      go.className = "primary";
      go.textContent = "Continue";
      const cancel = document.createElement("button");
      cancel.type = "button";
      cancel.className = "ghost";
      cancel.textContent = "Cancel";
      let done = false;
      const finish = (ok) => { if (done) return; done = true; dlg.close(); resolve(ok); };
      go.onclick = () => finish(true);
      cancel.onclick = () => finish(false);
      dlg.oncancel = () => finish(false);
      row.append(go, cancel);
      dlg.append(title, warn, row);
      dlg.showModal();
      go.focus();
    });
  }

  async function downloadWithCheck(source, format, preview) {
    let allow = false;
    if (preview && preview.key_files && preview.key_files.length) {
      if (!(await confirmKeyFiles(preview.key_warning))) return;
      allow = true;
    }
    startDownload(source, format, preview && preview.name, allow);
  }

  function startDownload(source, format, name, allowKeyFiles) {
    const a = document.createElement("a");
    a.href = downloadUrl(source, format, allowKeyFiles);
    a.download = name || "";
    a.style.display = "none";
    document.body.appendChild(a);
    a.click();
    a.remove();
    toast("Download started: " + (name || "file") + ". Your browser or the OSminiAI window saves it in its Downloads folder.");
  }

  async function runWebShare(source, format, name, allowKeyFiles) {
    try {
      const res = await fetch(downloadUrl(source, format, allowKeyFiles));
      if (!res.ok) throw new Error("Could not fetch file.");
      const blob = await res.blob();
      const file = new File([blob], name || "download", { type: "application/octet-stream" });
      if (!navigator.canShare({ files: [file] })) {
        startDownload(source, format, name, allowKeyFiles);
        return;
      }
      await navigator.share({ files: [file], title: name || "OSminiAI file" });
    } catch (err) {
      if (err && err.name === "AbortError") return;
      startDownload(source, format, name, allowKeyFiles);
    }
  }

  function injectStyles() {
    if (document.getElementById("share-actions-style")) return;
    const style = document.createElement("style");
    style.id = "share-actions-style";
    style.textContent = `
      .share-btn {
        font-size: 12px; padding: 3px 8px; border-radius: 8px;
        background: transparent; color: var(--muted); border: 1px solid var(--line);
        cursor: pointer; font-weight: 600; line-height: 1.3; vertical-align: middle;
      }
      .share-btn:hover, .share-btn:focus-visible {
        color: var(--text); border-color: var(--emerald); background: var(--emerald-dim);
      }
      .share-inline { margin-left: 8px; }
      .share-file-row {
        display: flex; align-items: center; gap: 4px; width: 100%;
      }
      .share-file-row > button.share-file-main {
        flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
      }
      .share-file-row > button.share-btn {
        flex: 0 0 auto; width: auto; padding: 4px 7px; text-align: center;
      }
      .share-file-row > input[type="checkbox"] {
        flex: 0 0 auto; margin: 0 2px 0 4px;
      }
      .share-menu {
        position: fixed; z-index: 90; min-width: 220px; max-width: min(320px, 94vw);
        background: var(--surface); color: var(--text); border: 1px solid var(--line);
        border-radius: 12px; padding: 8px; box-shadow: var(--shadow);
        display: flex; flex-direction: column; gap: 6px;
      }
      .share-menu button {
        width: 100%; text-align: left; padding: 8px 10px; border-radius: 8px;
        background: transparent; color: var(--text); border: 1px solid transparent;
        cursor: pointer; font-weight: 500;
      }
      .share-menu button:hover, .share-menu button:focus-visible {
        background: var(--emerald-dim); border-color: rgba(16, 185, 129, 0.35);
      }
      .share-menu .share-meta {
        font-size: 12px; color: var(--muted); padding: 2px 6px; overflow-wrap: anywhere;
      }
      .share-menu select { width: 100%; font-size: 13px; padding: 6px 8px; }
      dialog.share-dialog {
        width: min(520px, 96vw); max-height: 92vh; overflow: auto;
        background: var(--surface); color: var(--text);
        border: 1px solid var(--line); border-radius: 14px; padding: 18px;
        box-shadow: var(--shadow);
      }
      dialog.share-dialog::backdrop { background: rgba(0, 0, 0, 0.65); }
      dialog.share-dialog h3 { margin: 0 0 8px; font-size: 18px; }
      dialog.share-dialog label { display: grid; gap: 4px; margin: 10px 0; font-size: 14px; }
      dialog.share-dialog input, dialog.share-dialog select { width: 100%; }
      .share-preview-box {
        background: var(--surface-2); border: 1px solid var(--line); border-radius: 10px;
        padding: 10px 12px; margin: 10px 0; font-size: 13px;
      }
      .share-preview-box pre {
        margin: 8px 0 0; max-height: 150px; overflow: auto;
        white-space: pre-wrap; overflow-wrap: anywhere; color: var(--muted);
        font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 12px;
      }
      .share-warnings {
        display: flex; flex-direction: column; gap: 6px; margin: 10px 0;
      }
      .share-warn-item {
        border-left: 3px solid var(--amber); background: rgba(245, 158, 11, 0.12);
        color: #fde68a; padding: 7px 10px; border-radius: 6px; font-size: 13px;
      }
      .share-err-item {
        border-left: 3px solid var(--danger); background: rgba(248, 113, 113, 0.12);
        color: #fecaca; padding: 7px 10px; border-radius: 6px; font-size: 13px;
      }
      .share-result {
        margin-top: 10px; padding: 10px 12px; border-radius: 10px;
        border: 1px solid var(--line); background: var(--surface-2);
      }
      .share-offers-row {
        display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between;
        gap: 8px; padding: 8px 0; border-top: 1px solid var(--line);
      }
      .share-offers-row:first-child { border-top: 0; }
      .share-multi-bar {
        display: flex; flex-wrap: wrap; gap: 6px; align-items: center; margin-bottom: 8px;
      }
    `;
    document.head.appendChild(style);
  }

  let activeMenu = null;
  let activeMenuAnchor = null;

  function closeMenu(restoreFocus) {
    if (activeMenu) {
      activeMenu.remove();
      activeMenu = null;
    }
    if (restoreFocus && activeMenuAnchor && activeMenuAnchor.isConnected) {
      activeMenuAnchor.focus();
    }
    activeMenuAnchor = null;
  }

  document.addEventListener("click", (e) => {
    if (activeMenu && !activeMenu.contains(e.target) && e.target !== activeMenuAnchor) {
      closeMenu(false);
    }
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && activeMenu) {
      e.preventDefault();
      closeMenu(true);
    }
  });

  function positionMenu(menu, anchor) {
    const rect = anchor.getBoundingClientRect();
    const mw = menu.offsetWidth || 240;
    const mh = menu.offsetHeight || 200;
    let left = Math.min(rect.left, window.innerWidth - mw - 12);
    if (left < 8) left = 8;
    let top = rect.bottom + 6;
    if (top + mh > window.innerHeight - 8) {
      top = Math.max(8, rect.top - mh - 6);
    }
    menu.style.left = left + "px";
    menu.style.top = top + "px";
  }

  function makeDialog(id) {
    let dlg = document.getElementById(id);
    if (!dlg) {
      dlg = document.createElement("dialog");
      dlg.id = id;
      dlg.className = "share-dialog";
      document.body.appendChild(dlg);
    }
    return dlg;
  }

  async function openSaveDialog(source, initialFormat, initialPreview) {
    const dlg = makeDialog("share-save-dialog");
    let preview = initialPreview;
    let fmt = initialFormat || (preview && preview.formats && preview.formats[0]) || "";
    dlg.innerHTML = "";

    const title = document.createElement("h3");
    title.textContent = "Save to workspace";
    const lead = document.createElement("p");
    lead.className = "muted";
    lead.textContent = "Saves a copy in your OSminiAI workspace (default folder: saved/). Existing files are never overwritten.";

    const form = document.createElement("form");
    const fmtWrap = document.createElement("label");
    fmtWrap.textContent = "Format";
    const fmtSel = document.createElement("select");
    fmtWrap.appendChild(fmtSel);

    const nameWrap = document.createElement("label");
    nameWrap.textContent = "File name";
    const nameInput = document.createElement("input");
    nameInput.required = true;
    nameInput.autocomplete = "off";
    nameWrap.appendChild(nameInput);

    const noteEl = document.createElement("p");
    noteEl.className = "muted";
    const keyWarn = document.createElement("div");
    keyWarn.className = "share-warn-item";
    keyWarn.hidden = true;
    let keyAccepted = false;
    const errEl = document.createElement("div");
    errEl.className = "share-err-item";
    errEl.hidden = true;

    const actions = document.createElement("div");
    actions.className = "row";
    actions.style.marginTop = "12px";
    const saveBtn = document.createElement("button");
    saveBtn.type = "submit";
    saveBtn.className = "primary";
    saveBtn.textContent = "Save to workspace";
    const cancelBtn = document.createElement("button");
    cancelBtn.type = "button";
    cancelBtn.className = "ghost";
    cancelBtn.textContent = "Cancel";
    cancelBtn.onclick = () => dlg.close();
    actions.append(saveBtn, cancelBtn);

    form.append(fmtWrap, nameWrap, noteEl, keyWarn, errEl, actions);
    dlg.append(title, lead, form);

    function applyPreview(p) {
      preview = p;
      const formats = p.formats || [];
      fmtWrap.hidden = formats.length <= 1;
      fmtSel.replaceChildren(...formats.map(f => new Option(FORMAT_LABELS[f] || f, f)));
      if (formats.includes(fmt)) fmtSel.value = fmt;
      else if (formats.length) { fmt = formats[0]; fmtSel.value = fmt; }
      nameInput.value = "saved/" + (p.name || "saved-item.txt");
      const parts = [];
      if (p.size != null) parts.push("Size: " + formatBytes(p.size));
      if (p.hidden_count > 0) parts.push("Some private text was hidden.");
      keyAccepted = false;
      saveBtn.textContent = (p.key_files && p.key_files.length) ? "Save anyway" : "Save to workspace";
      if (p.key_files && p.key_files.length) {
        keyWarn.textContent = p.key_warning;
        keyWarn.hidden = false;
      } else {
        keyWarn.hidden = true;
      }
      parts.push("Single files up to 4 GiB · ZIP folders up to 1 GiB.");
      noteEl.textContent = parts.join(" · ");
      if (p.blocked) {
        errEl.textContent = p.blocked;
        errEl.hidden = false;
        saveBtn.disabled = true;
      } else {
        errEl.hidden = true;
        saveBtn.disabled = false;
      }
    }

    if (preview) applyPreview(preview);
    fmtSel.onchange = async () => {
      fmt = fmtSel.value;
      errEl.hidden = true;
      try {
        const p = await api(previewUrl(source, fmt));
        applyPreview(p);
      } catch (e) {
        errEl.textContent = e.message;
        errEl.hidden = false;
      }
    };

    form.onsubmit = async (e) => {
      e.preventDefault();
      errEl.hidden = true;
      if (preview && preview.key_files && preview.key_files.length) keyAccepted = true;
      saveBtn.disabled = true;
      saveBtn.textContent = "Saving…";
      try {
        const body = {
          source,
          format: fmt && fmt !== "original" ? fmt : undefined,
          name: nameInput.value.trim(),
          session: (typeof state !== "undefined" && state.session) ? state.session : "default",
          allow_key_files: keyAccepted,
        };
        const res = await api(SHARE_API + "/save", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(body),
        });
        const msg = res.renamed
          ? "Saved as " + res.saved_as + " (renamed to avoid overwriting)"
          : "Saved as " + res.saved_as;
        toast(msg);
        dlg.close();
        if (typeof loadFiles === "function") loadFiles().catch(() => {});
      } catch (err) {
        errEl.textContent = err.message;
        errEl.hidden = false;
      } finally {
        saveBtn.disabled = false;
        saveBtn.textContent = (preview && preview.key_files && preview.key_files.length) ? "Save anyway" : "Save to workspace";
      }
    };

    dlg.showModal();
    nameInput.focus();
  }

  async function openSendDialog(source, initialFormat, initialPreview) {
    const dlg = makeDialog("share-send-dialog");
    let fmt = initialFormat || (initialPreview && initialPreview.formats && initialPreview.formats[0]) || "";
    let requestId = newRequestId();
    let targetsData = null;
    dlg.innerHTML = "";

    const title = document.createElement("h3");
    title.textContent = "Send";
    const limitsNote = document.createElement("p");
    limitsNote.className = "muted";
    limitsNote.textContent = "Limits: Team chat & connected devices up to 8 MiB · Sending to an agent up to 64 MiB (saved in received/<agent>/).";

    const fmtWrap = document.createElement("label");
    fmtWrap.textContent = "Format";
    const fmtSel = document.createElement("select");
    fmtWrap.appendChild(fmtSel);
    const formats = (initialPreview && initialPreview.formats) || [];
    fmtWrap.hidden = formats.length <= 1;
    fmtSel.replaceChildren(...formats.map(f => new Option(FORMAT_LABELS[f] || f, f)));
    if (formats.includes(fmt)) fmtSel.value = fmt;

    const destWrap = document.createElement("label");
    destWrap.textContent = "Destination";
    const destSel = document.createElement("select");
    destWrap.appendChild(destSel);

    const previewBox = document.createElement("div");
    previewBox.className = "share-preview-box";
    previewBox.textContent = "Loading destinations…";

    const warningsBox = document.createElement("div");
    warningsBox.className = "share-warnings";

    const resultBox = document.createElement("div");
    resultBox.className = "share-result";
    resultBox.hidden = true;
    let keyFilesPending = false;

    const actions = document.createElement("div");
    actions.className = "row";
    actions.style.marginTop = "12px";
    const confirmBtn = document.createElement("button");
    confirmBtn.type = "button";
    confirmBtn.className = "primary";
    confirmBtn.textContent = "Confirm & Send";
    confirmBtn.disabled = true;
    const retryBtn = document.createElement("button");
    retryBtn.type = "button";
    retryBtn.className = "warn";
    retryBtn.textContent = "Retry";
    retryBtn.hidden = true;
    const closeBtn = document.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "ghost";
    closeBtn.textContent = "Close";
    closeBtn.onclick = () => dlg.close();
    actions.append(confirmBtn, retryBtn, closeBtn);

    dlg.append(title, limitsNote, fmtWrap, destWrap, previewBox, warningsBox, resultBox, actions);
    dlg.showModal();

    function currentTarget() {
      const val = destSel.value;
      if (val === "team") return { kind: "team" };
      if (val === "device") return { kind: "device" };
      if (val.startsWith("agent:")) return { kind: "agent", id: val.slice(6) };
      return null;
    }

    async function refreshReview() {
      keyFilesPending = false;
      confirmBtn.textContent = "Confirm & Send";
      const target = currentTarget();
      requestId = newRequestId();
      resultBox.hidden = true;
      retryBtn.hidden = true;
      warningsBox.replaceChildren();
      confirmBtn.disabled = true;
      if (!target) {
        previewBox.textContent = "Choose a destination above.";
        return;
      }
      previewBox.textContent = "Checking what will be sent…";
      try {
        const data = await api(SHARE_API + "/send/preview", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            source,
            format: fmt && fmt !== "original" ? fmt : undefined,
            target,
          }),
        });
        previewBox.replaceChildren();
        const whatLine = document.createElement("div");
        const strongWhat = document.createElement("strong");
        strongWhat.textContent = data.what.name;
        whatLine.append("Sending: ", strongWhat, " (" + formatBytes(data.what.size) + ")");
        const toLine = document.createElement("div");
        const strongTo = document.createElement("strong");
        strongTo.textContent = data.to.label;
        toLine.append("To: ", strongTo);
        previewBox.append(whatLine, toLine);
        if (data.what.preview) {
          const pre = document.createElement("pre");
          pre.textContent = data.what.preview;
          previewBox.append(pre);
        }
        keyFilesPending = !!(data.key_files && data.key_files.length);
        if (keyFilesPending) {
          const div = document.createElement("div");
          div.className = "share-warn-item";
          div.textContent = data.key_warning;
          warningsBox.append(div);
        }
        confirmBtn.textContent = keyFilesPending ? "Send anyway" : "Confirm & Send";
        for (const w of data.warnings || []) {
          const div = document.createElement("div");
          div.className = "share-warn-item";
          div.textContent = w;
          warningsBox.append(div);
        }
        confirmBtn.disabled = false;
      } catch (err) {
        previewBox.textContent = "";
        const div = document.createElement("div");
        div.className = "share-err-item";
        div.textContent = err.message;
        warningsBox.append(div);
        confirmBtn.disabled = true;
      }
    }

    async function doSend() {
      const target = currentTarget();
      if (!target) return;
      confirmBtn.disabled = true;
      retryBtn.disabled = true;
      resultBox.hidden = false;
      resultBox.textContent = "Sending…";
      try {
        const res = await api(SHARE_API + "/send", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            source,
            format: fmt && fmt !== "original" ? fmt : undefined,
            target,
            request_id: requestId,
            confirm: true,
            session: (typeof state !== "undefined" && state.session) ? state.session : "default",
            allow_key_files: keyFilesPending,
          }),
        });
        resultBox.replaceChildren();
        const badge = document.createElement("span");
        const st = res.state || "sent";
        badge.className = "pill" + (st === "failed" ? " bad" : st === "waiting" ? " warn" : "");
        badge.textContent = st === "sent" ? "Sent" : st === "waiting" ? "Waiting" : "Failed";
        const msg = document.createElement("span");
        msg.style.marginLeft = "8px";
        msg.textContent = res.message ? " " + res.message : "";
        resultBox.append(badge, msg);
        if (st === "failed") {
          retryBtn.hidden = false;
          retryBtn.disabled = false;
        } else {
          retryBtn.hidden = true;
          toast(res.message || "Sent");
          if (typeof loadTeam === "function") loadTeam().catch(() => {});
          if (typeof loadFiles === "function") loadFiles().catch(() => {});
        }
      } catch (err) {
        resultBox.replaceChildren();
        const badge = document.createElement("span");
        badge.className = "pill bad";
        badge.textContent = "Failed";
        const msg = document.createElement("span");
        msg.style.marginLeft = "8px";
        msg.textContent = " " + err.message;
        resultBox.append(badge, msg);
        retryBtn.hidden = false;
        retryBtn.disabled = false;
      }
    }

    confirmBtn.onclick = () => doSend();
    // Retry intentionally reuses the exact same requestId so duplicates never happen.
    retryBtn.onclick = () => doSend();
    fmtSel.onchange = () => { fmt = fmtSel.value; refreshReview(); };
    destSel.onchange = () => refreshReview();

    try {
      targetsData = await api(SHARE_API + "/targets");
      destSel.replaceChildren();
      const teamGroup = document.createElement("optgroup");
      teamGroup.label = "Team & connected devices";
      teamGroup.append(
        new Option("Team chat", "team"),
        new Option(
          "Connected device (phone / paired bots via Team chat)" + (targetsData.phone_paired ? "" : " · pair phone in Team"),
          "device"
        )
      );
      destSel.append(teamGroup);

      const agents = targetsData.agents || [];
      if (agents.length) {
        const agentGroup = document.createElement("optgroup");
        agentGroup.label = "In-app agents";
        for (const a of agents) {
          const tag = a.cloud ? "Online model" : "Local private";
          agentGroup.append(new Option(a.name + " · " + tag + " (" + a.model_label + ")", "agent:" + a.id));
        }
        destSel.append(agentGroup);
      }
      await refreshReview();
    } catch (err) {
      previewBox.textContent = err.message;
    }
  }

  async function openMenu(anchor, source) {
    if (activeMenu && activeMenuAnchor === anchor) {
      closeMenu(false);
      return;
    }
    closeMenu(false);
    const menu = document.createElement("div");
    menu.className = "share-menu";
    menu.setAttribute("role", "menu");
    const loading = document.createElement("div");
    loading.className = "share-meta";
    loading.textContent = "Loading…";
    menu.append(loading);
    document.body.appendChild(menu);
    activeMenu = menu;
    activeMenuAnchor = anchor;
    positionMenu(menu, anchor);

    let preview;
    try {
      preview = await api(previewUrl(source));
    } catch (err) {
      if (activeMenu !== menu) return;
      menu.replaceChildren();
      const e = document.createElement("div");
      e.className = "share-err-item";
      e.textContent = err.message;
      menu.append(e);
      positionMenu(menu, anchor);
      return;
    }
    if (activeMenu !== menu) return;
    menu.replaceChildren();

    if (preview.blocked) {
      const b = document.createElement("div");
      b.className = "share-err-item";
      b.textContent = preview.blocked;
      menu.append(b);
      positionMenu(menu, anchor);
      return;
    }

    const meta = document.createElement("div");
    meta.className = "share-meta";
    const metaParts = [preview.name, formatBytes(preview.size)];
    if (preview.hidden_count > 0) metaParts.push("Some private text was hidden");
    meta.textContent = metaParts.filter(Boolean).join(" · ");
    menu.append(meta);

    let selectedFormat = (preview.formats && preview.formats[0]) || "";
    let currentPreview = preview;
    if (preview.formats && preview.formats.length > 1) {
      const fmtSel = document.createElement("select");
      fmtSel.setAttribute("aria-label", "Format");
      for (const f of preview.formats) {
        fmtSel.add(new Option(FORMAT_LABELS[f] || f, f));
      }
      fmtSel.value = selectedFormat;
      fmtSel.onchange = async () => {
        selectedFormat = fmtSel.value;
        try {
          currentPreview = await api(previewUrl(source, selectedFormat));
          const mp = [currentPreview.name, formatBytes(currentPreview.size)];
          if (currentPreview.hidden_count > 0) mp.push("Some private text was hidden");
          meta.textContent = mp.filter(Boolean).join(" · ");
        } catch {}
      };
      menu.append(fmtSel);
    }

    function addItem(label, onClick) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.setAttribute("role", "menuitem");
      btn.textContent = label;
      btn.onclick = () => { closeMenu(false); onClick(); };
      menu.append(btn);
      return btn;
    }

    const firstBtn = addItem("Save to workspace…", () => openSaveDialog(source, selectedFormat, currentPreview));
    addItem("Download", () => downloadWithCheck(source, selectedFormat, currentPreview));
    if (canWebShare(currentPreview.size)) {
      addItem("Share…", async () => {
        let allow = false;
        if (currentPreview.key_files && currentPreview.key_files.length) {
          if (!(await confirmKeyFiles(currentPreview.key_warning))) return;
          allow = true;
        }
        runWebShare(source, selectedFormat, currentPreview.name, allow);
      });
    }
    addItem("Send…", () => openSendDialog(source, selectedFormat, currentPreview));

    positionMenu(menu, anchor);
    firstBtn.focus();
  }

  function makeTrigger(label, getSource, extraClass = "share-inline") {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "share-btn" + (extraClass ? " " + extraClass : "");
    btn.textContent = label;
    btn.title = "Save, download or send";
    btn.onclick = (e) => {
      e.stopPropagation();
      const src = getSource();
      if (!src) { toast("Nothing selected to share."); return; }
      openMenu(btn, src);
    };
    return btn;
  }

  // 1. Agent messages & whole chat
  function wireAgentChat() {
    const clearBtn = document.getElementById("bot-clear");
    if (clearBtn && !document.getElementById("share-chat-btn")) {
      const chatBtn = document.createElement("button");
      chatBtn.type = "button";
      chatBtn.id = "share-chat-btn";
      chatBtn.className = "ghost";
      chatBtn.textContent = "Save / send chat";
      chatBtn.onclick = () => {
        const agent = document.getElementById("bot-select")?.value;
        if (!agent) return toast("Select an agent first.");
        openMenu(chatBtn, { kind: "agent_chat", agent });
      };
      clearBtn.after(chatBtn);
    }

    const thread = document.getElementById("bot-thread");
    if (!thread) return;
    const decorate = () => {
      const articles = [...thread.children].filter(el => el.tagName === "ARTICLE" && !el.classList.contains("card"));
      articles.forEach((article, index) => {
        if (article.dataset.shareIndex === String(index) && article.querySelector(".share-btn")) return;
        article.querySelectorAll(".share-btn").forEach(b => b.remove());
        article.dataset.shareIndex = String(index);
        const btn = makeTrigger("Save / send", () => {
          const agent = document.getElementById("bot-select")?.value;
          return agent ? { kind: "agent_message", agent, index } : null;
        });
        const pill = article.querySelector(".pill");
        if (pill) pill.after(btn);
        else article.prepend(btn);
      });
    };
    decorate();
    new MutationObserver(() => { decorate(); loadOffers().catch(() => {}); })
      .observe(thread, { childList: true });
  }

  // 2. Offered by your agents panel
  let offersCard, offersList;
  async function loadOffers() {
    if (!offersCard || !offersList) return;
    let data;
    try { data = await api(SHARE_API + "/offers"); }
    catch { return; }
    const offers = data.offers || [];
    offersCard.hidden = offers.length === 0;
    offersList.replaceChildren();
    for (const offer of offers) {
      const row = document.createElement("div");
      row.className = "share-offers-row";
      const info = document.createElement("div");
      info.style.flex = "1 1 200px";
      const who = document.createElement("span");
      who.className = "pill";
      who.textContent = offer.agent || "Agent";
      const what = document.createElement("strong");
      what.style.marginLeft = "8px";
      what.textContent = offer.name || offer.path || "Offered text";
      info.append(who, what);
      if (offer.note) {
        const note = document.createElement("div");
        note.className = "muted";
        note.textContent = offer.note;
        info.append(note);
      }
      const controls = document.createElement("div");
      controls.className = "row";
      const actionBtn = makeTrigger("Save / send", () => ({ kind: "offer", id: offer.id }), "");
      const dismissBtn = document.createElement("button");
      dismissBtn.type = "button";
      dismissBtn.className = "ghost";
      dismissBtn.textContent = "Dismiss";
      dismissBtn.onclick = async () => {
        dismissBtn.disabled = true;
        try {
          await api(SHARE_API + "/offers/" + encodeURIComponent(offer.id) + "/dismiss", { method: "POST" });
          await loadOffers();
        } catch (err) {
          toast(err.message);
          dismissBtn.disabled = false;
        }
      };
      controls.append(actionBtn, dismissBtn);
      row.append(info, controls);
      offersList.append(row);
    }
  }

  function wireOffersPanel() {
    const botChat = document.getElementById("bot-chat");
    const thread = document.getElementById("bot-thread");
    if (!botChat || !thread || document.getElementById("share-offers-card")) return;
    const convCard = thread.closest(".card");
    offersCard = document.createElement("div");
    offersCard.id = "share-offers-card";
    offersCard.className = "card";
    offersCard.style.marginBottom = "14px";
    offersCard.hidden = true;
    const h2 = document.createElement("h2");
    h2.textContent = "Offered by your agents";
    offersList = document.createElement("div");
    offersList.id = "share-offers-list";
    offersCard.append(h2, offersList);
    if (convCard) convCard.before(offersCard);
    else botChat.append(offersCard);
    loadOffers().catch(() => {});
    setInterval(() => {
      if (botChat.classList.contains("active")) loadOffers().catch(() => {});
    }, 4000);
  }

  // 3. Team posts, messages, and attachments
  function wireTeamCards() {
    const container = document.getElementById("team-cards");
    if (!container) return;
    let decorating = false;
    const decorate = () => {
      if (decorating) return;
      decorating = true;
      try {
        // Attachments: <a href="/api/team/file/<id>">
        container.querySelectorAll('a[href*="/api/team/file/"]').forEach((link) => {
          if (link.dataset.shareAttached) return;
          const m = link.getAttribute("href")?.match(/\/api\/team\/file\/([^/?#]+)/);
          if (!m) return;
          link.dataset.shareAttached = "1";
          const id = decodeURIComponent(m[1]);
          const btn = makeTrigger("Save / send", () => ({ kind: "team_file", id }));
          link.after(btn);
        });

        const data = typeof teamData !== "undefined" ? teamData : null;
        if (!data) return;

        for (const card of container.children) {
          if (card.tagName !== "ARTICLE") continue;
          const header = card.querySelector(":scope > .row");
          const botName = header?.querySelector("strong")?.textContent?.trim();
          const pillText = header?.querySelector(".pill")?.textContent?.trim();
          if (!botName || pillText !== "External bot") continue;

          const body = card.children[1];
          if (!body) continue;
          const posts = (data.posts || []).filter(p => p.bot === botName).reverse();
          const messages = (data.messages || []).filter(m => !m.run && m.bot === botName);

          // Latest post
          if (posts.length && !body.dataset.sharePostDone) {
            body.dataset.sharePostDone = "1";
            const latest = posts[0];
            const id = body.dataset.postId || latest.id;
            const anchor = body.querySelector(":scope > .muted") || body.firstElementChild;
            if (anchor) {
              anchor.append(makeTrigger("Save / send", () => ({ kind: "team_post", id })));
            }
          }

          // Earlier posts in <details>
          const details = body.querySelector(":scope > details");
          if (details && posts.length > 1 && !details.dataset.shareEarlierDone) {
            details.dataset.shareEarlierDone = "1";
            const earlier = posts.slice(1);
            let idx = 0;
            for (const child of [...details.children]) {
              if (child.tagName === "SUMMARY") continue;
              if (idx >= earlier.length) break;
              const p = earlier[idx];
              if (child.classList.contains("needs-you") || (child.tagName === "P" && child.textContent.includes(p.doing))) {
                const pid = child.dataset.postId || p.id;
                child.append(makeTrigger("Save / send", () => ({ kind: "team_post", id: pid })));
                idx++;
              }
            }
          }

          // User messages in .thread
          const thread = body.querySelector(":scope > .thread");
          if (thread && messages.length && !thread.dataset.shareThreadDone) {
            thread.dataset.shareThreadDone = "1";
            const headers = [...thread.children].filter(el => el.tagName === "DIV" && el.classList.contains("muted") && el.textContent.startsWith("You · "));
            headers.forEach((hdr, i) => {
              const msg = messages[i];
              if (!msg) return;
              const mid = hdr.dataset.messageId || msg.id;
              hdr.append(makeTrigger("Save / send", () => ({ kind: "team_message", id: mid })));
            });
          }
        }
      } finally {
        decorating = false;
      }
    };
    decorate();
    new MutationObserver(decorate).observe(container, { childList: true, subtree: true });
  }

  // 4. Workspace files & folders (+ multi-file ZIP selection)
  function wireWorkspaceFiles() {
    const currentFile = document.getElementById("current-file");
    const saveFileBtn = document.getElementById("save-file");
    if (saveFileBtn && !document.getElementById("share-current-file")) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.id = "share-current-file";
      btn.className = "ghost";
      btn.textContent = "Save / send";
      btn.onclick = () => {
        const path = typeof state !== "undefined" ? state.file : null;
        if (!path) return toast("Select a file first.");
        openMenu(btn, { kind: "workspace", session: state.session || "default", paths: [path] });
      };
      saveFileBtn.before(btn);
    }

    const fileList = document.getElementById("file-list");
    if (!fileList) return;
    let multiMode = false;
    const selected = new Set();

    const bar = document.createElement("div");
    bar.className = "share-multi-bar";
    const toggleMulti = document.createElement("button");
    toggleMulti.type = "button";
    toggleMulti.className = "ghost";
    toggleMulti.style.padding = "5px 9px";
    toggleMulti.style.fontSize = "12px";
    toggleMulti.textContent = "Select multiple";
    const zipBtn = document.createElement("button");
    zipBtn.type = "button";
    zipBtn.className = "primary";
    zipBtn.style.padding = "5px 9px";
    zipBtn.style.fontSize = "12px";
    zipBtn.hidden = true;
    zipBtn.onclick = () => {
      if (!selected.size) return;
      openMenu(zipBtn, {
        kind: "workspace",
        session: (typeof state !== "undefined" && state.session) ? state.session : "default",
        paths: [...selected],
      });
    };
    bar.append(toggleMulti, zipBtn);
    const split = fileList.closest(".split");
    (split || fileList).before(bar);

    function updateZipBtn() {
      zipBtn.hidden = !multiMode || selected.size === 0;
      zipBtn.textContent = "Save / send ZIP (" + selected.size + ")";
    }

    let decorating = false;
    const decorate = () => {
      if (decorating) return;
      decorating = true;
      try {
        const existingPaths = new Set();
        const children = [...fileList.children];
        for (const child of children) {
          if (child.tagName !== "BUTTON") continue;
          const raw = child.textContent || "";
          const isDir = raw.startsWith("▸ ");
          const path = isDir ? raw.slice(2) : raw;
          if (!path) continue;
          existingPaths.add(path);

          const row = document.createElement("div");
          row.className = "share-file-row";
          child.classList.add("share-file-main");

          if (multiMode) {
            const cb = document.createElement("input");
            cb.type = "checkbox";
            cb.checked = selected.has(path);
            cb.setAttribute("aria-label", "Select " + path);
            cb.onchange = () => {
              if (cb.checked) selected.add(path);
              else selected.delete(path);
              updateZipBtn();
            };
            row.append(cb);
          }

          child.replaceWith(row);
          row.append(child);
          const trigger = makeTrigger("⋯", () => ({
            kind: "workspace",
            session: (typeof state !== "undefined" && state.session) ? state.session : "default",
            paths: [path],
          }), "");
          trigger.setAttribute("aria-label", "Save, download or send " + path);
          row.append(trigger);
        }
        // Keep selected clean for already-wrapped rows on multiMode toggle
        for (const row of fileList.querySelectorAll(".share-file-row")) {
          const btn = row.querySelector("button.share-file-main");
          if (!btn) continue;
          const raw = btn.textContent || "";
          const path = raw.startsWith("▸ ") ? raw.slice(2) : raw;
          existingPaths.add(path);
          let cb = row.querySelector('input[type="checkbox"]');
          if (multiMode && !cb) {
            cb = document.createElement("input");
            cb.type = "checkbox";
            cb.checked = selected.has(path);
            cb.setAttribute("aria-label", "Select " + path);
            cb.onchange = () => {
              if (cb.checked) selected.add(path);
              else selected.delete(path);
              updateZipBtn();
            };
            row.prepend(cb);
          } else if (!multiMode && cb) {
            cb.remove();
          }
        }
        for (const p of [...selected]) {
          if (!existingPaths.has(p)) selected.delete(p);
        }
        updateZipBtn();
      } finally {
        decorating = false;
      }
    };

    toggleMulti.onclick = () => {
      multiMode = !multiMode;
      if (!multiMode) selected.clear();
      toggleMulti.textContent = multiMode ? "Done selecting" : "Select multiple";
      decorate();
    };

    decorate();
    new MutationObserver(decorate).observe(fileList, { childList: true });
  }

  // 5. Run output dialog
  function wireRunOutput() {
    const dlg = document.getElementById("output-dialog");
    const title = document.getElementById("output-title");
    if (!dlg || !title || document.getElementById("share-run-output")) return;
    const btn = document.createElement("button");
    btn.type = "button";
    btn.id = "share-run-output";
    btn.className = "ghost";
    btn.style.marginBottom = "8px";
    btn.textContent = "Save / send output";
    btn.onclick = () => {
      const id = dlg.dataset.runId;
      if (!id) return toast("Run output is not ready.");
      openMenu(btn, { kind: "run_output", id });
    };
    title.after(btn);
  }

  function init() {
    injectStyles();
    wireAgentChat();
    wireOffersPanel();
    wireTeamCards();
    wireWorkspaceFiles();
    wireRunOutput();
  }

  setTimeout(init, 0);
})();
