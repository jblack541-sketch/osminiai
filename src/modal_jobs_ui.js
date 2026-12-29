(function () {
  // Cloud GPU jobs panel. Kept in its own file so other changes to ui.html stay separate.
  function ready(fn) {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", fn);
    else fn();
  }
  ready(function () {
    var host = document.getElementById("free-stack");
    if (!host || document.getElementById("modal-jobs")) return;
    var box = document.createElement("div");
    box.id = "modal-jobs";
    box.style.cssText = "margin-top:16px;padding:12px;border:1px solid #8884;border-radius:8px";
    box.innerHTML =
      '<h3>Cloud GPU jobs (rented, paid from Modal credit)</h3>' +
      '<p>The rented cloud GPUs stay <b>off</b>. One starts only after you click <b>Approve</b> for a single job, and it is shut down and checked as soon as that job ends. Nothing outside this computer can wake it.</p>' +
      '<p>Jobs you mark private or 18+ can still run. They leave this PC and go to Modal, so the approval shows a warning first.</p>' +
      '<p id="mj-startup"></p>' +
      '<label>Job: <select id="mj-kind"><option value="chat">Big-model chat (gpt-oss-20b)</option><option value="3d">Picture to 3D model (Pixal3D)</option></select></label> ' +
      '<div id="mj-chat"><label>Message<br><textarea id="mj-prompt" rows="3" style="width:100%"></textarea></label></div>' +
      '<div id="mj-3d" hidden><label>Picture (PNG or JPG; transparent PNG is fine)<br><input id="mj-image" type="file" accept="image/png,image/jpeg,image/webp"></label></div>' +
      '<p><label><input type="checkbox" id="mj-private"> This is private</label> <label><input type="checkbox" id="mj-adult"> This is 18+ content</label> <label><input type="checkbox" id="mj-minor"> This is sexual content involving a minor</label></p>' +
      '<p>3D model files: Pixal3D (MIT), TRELLIS.2 shape and texture decoders (MIT), BiRefNet (MIT), and a DINOv3 image encoder under the <a href="https://ai.meta.com/resources/models-and-libraries/dinov3-license/" target="_blank" rel="noopener">DINOv3 License</a>. The DINOv3 License is not MIT: if you share the DINOv3 files you must pass on that license and show "Built with DINOv3", and military, weapons, nuclear and espionage uses are not allowed. ComfyUI (GPL-3.0) runs as a separate program. No Hugging Face account is needed.</p>' +
      '<button id="mj-preview" type="button">Show cost and time</button>' +
      '<div id="mj-quote" hidden style="margin-top:8px;padding:8px;border:1px dashed #8888"></div>' +
      '<p><button id="mj-approve" type="button" hidden>Approve and start this job</button> <button id="mj-no" type="button" hidden>Do not start</button></p>' +
      '<div id="mj-jobs"></div>' +
      '<p id="mj-msg" role="status"></p>';
    host.appendChild(box);

    var approval = null;
    var $ = function (id) { return document.getElementById(id); };
    function say(t) { $("mj-msg").textContent = t; }
    function kindChanged() {
      var k = $("mj-kind").value;
      $("mj-chat").hidden = k !== "chat";
      $("mj-3d").hidden = k !== "3d";
    }
    $("mj-kind").addEventListener("change", kindChanged);
    kindChanged();

    function readImage() {
      return new Promise(function (resolve, reject) {
        var f = $("mj-image").files[0];
        if (!f) return resolve("");
        var r = new FileReader();
        r.onload = function () { resolve(String(r.result)); };
        r.onerror = reject;
        r.readAsDataURL(f);
      });
    }
    async function call(url, method, body) {
      var res = await fetch(url, {
        method: method || "GET",
        headers: body ? { "Content-Type": "application/json" } : {},
        body: body ? JSON.stringify(body) : undefined,
      });
      var data = await res.json().catch(function () { return {}; });
      if (!res.ok) throw new Error(data.error || ("HTTP " + res.status));
      return data;
    }
    function money(x) { return x == null ? "unknown" : "$" + Number(x).toFixed(2); }

    $("mj-preview").addEventListener("click", async function () {
      say("");
      approval = null;
      $("mj-approve").hidden = true;
      $("mj-no").hidden = true;
      try {
        var kind = $("mj-kind").value;
        var body = {
          kind: kind,
          prompt: $("mj-prompt").value,
          image_base64: kind === "3d" ? await readImage() : "",
          private: $("mj-private").checked,
          adult: $("mj-adult").checked,
          minor_sexual: $("mj-minor").checked,
        };
        var q = await call("/api/modal-jobs/preview", "POST", body);
        approval = q.approval_id;
        $("mj-quote").hidden = false;
        $("mj-quote").innerHTML =
          "<b>What will run:</b> " + q.what_will_run + "<br>" +
          "<b>Where:</b> " + q.where + "<br>" +
          "<b>Estimated time:</b> about " + q.estimated_minutes + " minutes (stops by itself after " + q.time_limit_minutes + " minutes)<br>" +
          "<b>Estimated cost:</b> about " + money(q.estimated_cost_usd) + "<br>" +
          "<b>Used this month:</b> " + money(q.month_to_date_metered_usd) + " (billed so far " + money(q.month_to_date_billed_usd) + ")<br>" +
          "<b>Credit left (estimate):</b> " + money(q.credit_left_estimate_usd) + "<br>" +
          "<b>Monthly limit:</b> " + money(q.monthly_limit_usd) + "<br>" +
          (q.private_or_adult_warning ? "<b>" + q.privacy + "</b>" : q.privacy);
        $("mj-approve").hidden = false;
        $("mj-no").hidden = false;
      } catch (e) {
        $("mj-quote").hidden = true;
        say(e.message);
      }
    });
    $("mj-no").addEventListener("click", function () {
      approval = null;
      $("mj-approve").hidden = true;
      $("mj-no").hidden = true;
      $("mj-quote").hidden = true;
      say("Not started. No cloud GPU was turned on.");
    });
    $("mj-approve").addEventListener("click", async function () {
      if (!approval) return;
      var id = approval;
      approval = null;
      $("mj-approve").hidden = true;
      $("mj-no").hidden = true;
      try {
        await call("/api/modal-jobs/start", "POST", { approval_id: id, approved: true });
        say("Job started.");
        refresh();
      } catch (e) {
        say(e.message);
      }
    });

    async function refresh() {
      try {
        var s = await call("/api/modal-jobs/status");
        var sc = s.startup_check || {};
        var extra = (sc.old_always_on_apps_still_deployed || []).length
          ? " Old always-on Modal apps are still deployed: " + sc.old_always_on_apps_still_deployed.join(", ") + "."
          : "";
        $("mj-startup").textContent = (sc.message || "") + extra + (s.modal_cli_found ? "" : " The Modal command was not found.");
        var html = "";
        (s.jobs || []).forEach(function (j) {
          html += '<div style="border-top:1px solid #8884;padding:6px 0"><b>' + j.kind + "</b> — " + j.status + ". " + (j.message || "") +
            "<br>Time: " + Math.round(j.elapsed_seconds) + " s. Estimated cost " + money(j.estimated_cost_usd) +
            ". Actual cost " + (j.actual_cost_usd == null ? "not reported yet" : money(j.actual_cost_usd)) +
            "<br>" + (j.cleanup_note || "");
          if (j.result_text) html += "<pre style='white-space:pre-wrap'>" + String(j.result_text).replace(/[<&]/g, function (c) { return c === "<" ? "&lt;" : "&amp;"; }) + "</pre>";
          if (j.result_path) html += "<br>Saved: <code>" + j.result_path + "</code>";
          if (j.status === "running" || j.status === "starting") html += ' <button type="button" data-cancel="' + j.id + '">Cancel</button>';
          html += "</div>";
        });
        $("mj-jobs").innerHTML = html;
        $("mj-jobs").querySelectorAll("[data-cancel]").forEach(function (b) {
          b.addEventListener("click", async function () {
            try { await call("/api/modal-jobs/" + b.getAttribute("data-cancel") + "/cancel", "POST", {}); } catch (e) { say(e.message); }
          });
        });
      } catch (e) {
        /* status is optional */
      }
    }
    refresh();
    setInterval(refresh, 3000);
  });
})();
