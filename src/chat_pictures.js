// Shared by Mini and the dashboard. Keep drafts scoped to one bot.
function picturePicker(form, input, notice, dropZone = form) {
  const attach = document.createElement("button");
  attach.type = "button";
  attach.title = "Attach pictures";
  attach.setAttribute("aria-label", attach.title);
  attach.textContent = "📎";
  input.after(attach);
  const picker = document.createElement("input");
  picker.type = "file";
  picker.accept = "image/png,image/jpeg,image/gif,image/webp";
  picker.multiple = true;
  picker.hidden = true;
  picker.tabIndex = -1;
  picker.setAttribute("aria-hidden", "true");
  form.append(picker);
  attach.onclick = () => picker.click();
  const preview = document.createElement("div");
  form.before(preview);
  let items = [], generation = 0, busy = false, locked = false;

  function draw() {
    preview.replaceChildren();
    preview.hidden = !items.length;
    for (const item of items) {
      const remove = document.createElement("button");
      remove.type = "button";
      remove.title = "Remove " + item.name;
      remove.disabled = locked || busy;
      const img = document.createElement("img");
      img.src = item.url;
      img.alt = item.name;
      img.style.cssText = "width:46px;height:46px;object-fit:cover;vertical-align:middle";
      remove.append(img, " ×");
      remove.onclick = () => { items = items.filter(i => i !== item); draw(); };
      preview.append(remove);
    }
    attach.disabled = busy || locked;
  }

  async function prepare(file, budget) {
    if (!/^image\/(png|jpeg|gif|webp)$/.test(file.type))
      throw Error("Choose a PNG, JPEG, GIF or WebP picture.");
    const img = new Image();
    img.src = await new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(reader.result);
      reader.onerror = () => reject(Error("Cannot read picture."));
      reader.readAsDataURL(file);
    });
    await img.decode().catch(() => { throw Error("Cannot open this picture."); });
    if (img.src.length <= budget) return {name:file.name, url:img.src};
    const canvas = document.createElement("canvas");
    const ctx = canvas.getContext("2d");
    for (let size = Math.min(2048, Math.max(img.width,img.height)); size >= 1; size = Math.floor(size * .75)) {
      const scale = size / Math.max(img.width,img.height);
      canvas.width = Math.max(1, Math.round(img.width * scale));
      canvas.height = Math.max(1, Math.round(img.height * scale));
      ctx.fillStyle = "white";
      ctx.fillRect(0,0,canvas.width,canvas.height);
      ctx.drawImage(img,0,0,canvas.width,canvas.height);
      const url = canvas.toDataURL("image/jpeg", .86);
      if (url.length <= budget) return {name:file.name.replace(/\.[^.]+$/, "") + ".jpg", url};
    }
    throw Error("Pictures are too large. Remove one and try again.");
  }

  async function add(files) {
    if (attach.hidden || locked || busy || !files.length) return;
    if (items.length + files.length > 4) return notice("Attach up to 4 pictures per message.");
    const current = generation;
    busy = true;
    draw();
    try {
      const batch = [...items.map(i => i.file), ...files];
      const limit = 7 * 1024 * 1024;
      const encodedSize = batch.reduce((sum, f) => sum + Math.ceil(f.size / 3) * 4 + 32, 0);
      const budget = encodedSize <= limit ? limit : Math.floor(limit / batch.length);
      const next = [];
      for (const file of batch) {
        next.push({file, ...await prepare(file, budget)});
        if (current !== generation) return;
      }
      items = next;
    } catch (error) {
      if (current === generation) notice(error.message);
    } finally {
      if (current === generation) { busy = false; draw(); }
    }
  }
  picker.onchange = () => { add([...picker.files]); picker.value = ""; };
  input.addEventListener("paste", e => {
    if (e.clipboardData.files.length) { e.preventDefault(); add([...e.clipboardData.files]); }
  });
  dropZone.addEventListener("dragover", e => e.preventDefault());
  dropZone.addEventListener("drop", e => { e.preventDefault(); add([...e.dataTransfer.files]); });
  function clear() { generation++; items = []; busy = false; draw(); }
  draw();
  return {
    clear,
    enable(on) { attach.hidden = !on; if (!on && (busy || items.length)) clear(); },
    lock(value) { locked = value; draw(); },
    files() {
      if (busy) { notice("Wait for the pictures to finish loading."); return null; }
      return items.map(({name,url}) => ({name, data:url.split(",")[1]}));
    }
  };
}
