// Discovery of ComfyUI workflows the user already has on this PC (read-only),
// plus conversion of ComfyUI editor-format (UI) workflows to API format using
// the running ComfyUI's /object_info.

#[derive(Debug, Clone, Serialize)]
pub struct FoundWorkflow {
    pub name: String,
    pub path: String,
    pub folder: String,
    /// "api" or "ui"
    pub format: String,
    /// "image", "image_edit", "video" or "unknown"
    pub kind: String,
    /// API format with a detectable prompt node and no required input picture.
    pub auto_usable: bool,
    pub note: String,
}

fn api_graph_of(raw: &serde_json::Value) -> Option<serde_json::Map<String, serde_json::Value>> {
    unwrap_comfy_prompt_graph(raw).ok()
}

fn class_has(graph: &serde_json::Map<String, serde_json::Value>, needles: &[&str]) -> bool {
    graph.values().any(|n| {
        n.get("class_type")
            .and_then(|c| c.as_str())
            .map(|c| {
                let l = c.to_ascii_lowercase();
                needles.iter().any(|k| l.contains(k))
            })
            .unwrap_or(false)
    })
}

fn api_needs_input_image(graph: &serde_json::Map<String, serde_json::Value>) -> bool {
    graph.values().any(|n| {
        let ct = n
            .get("class_type")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        ct.starts_with("loadimage") || ct == "loadimagemask"
    })
}

fn ui_needs_input_image(nodes: &[serde_json::Value]) -> bool {
    nodes.iter().any(|n| {
        n.get("type")
            .and_then(|t| t.as_str())
            .map(|t| t.to_ascii_lowercase().starts_with("loadimage"))
            .unwrap_or(false)
    })
}

fn ui_has_type(nodes: &[serde_json::Value], needles: &[&str]) -> bool {
    nodes.iter().any(|n| {
        n.get("type")
            .and_then(|t| t.as_str())
            .map(|t| {
                let l = t.to_ascii_lowercase();
                needles.iter().any(|k| l.contains(k))
            })
            .unwrap_or(false)
    })
}

const VIDEO_MARKERS: &[&str] = &["video", "vhs_", "animatediff", "savewebm", "svd"];

/// Classify one workflow file. Returns None when it is not a ComfyUI workflow.
fn classify_workflow_file(path: &Path, folder: &str) -> Option<FoundWorkflow> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > 8 * 1024 * 1024 {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let raw: serde_json::Value = serde_json::from_str(&text).ok()?;
    let name = path.file_stem()?.to_string_lossy().to_string();
    let path_s = path.to_string_lossy().to_string();
    if let Some(nodes) = raw.get("nodes").and_then(|n| n.as_array()) {
        let video = ui_has_type(nodes, VIDEO_MARKERS);
        let edit = ui_needs_input_image(nodes);
        let kind = if video {
            "video"
        } else if edit {
            "image_edit"
        } else {
            "image"
        };
        return Some(FoundWorkflow {
            name,
            path: path_s,
            folder: folder.to_string(),
            format: "ui".to_string(),
            kind: kind.to_string(),
            auto_usable: false,
            note: "Saved in ComfyUI's editor format. OSminiAI converts it automatically when ComfyUI is running; otherwise open it in ComfyUI and use Export (API).".to_string(),
        });
    }
    let graph = api_graph_of(&raw)?;
    let video = class_has(&graph, VIDEO_MARKERS);
    let edit = api_needs_input_image(&graph);
    let prompt_ok = patch_custom_workflow(
        &raw,
        "probe",
        None,
        1,
        &CustomWorkflowMapping::default(),
    )
    .is_ok();
    let kind = if video {
        "video"
    } else if edit {
        "image_edit"
    } else {
        "image"
    };
    let auto = prompt_ok && !video && !edit;
    let note = if auto {
        "Ready to use automatically.".to_string()
    } else if edit {
        "Needs a picture to edit, so it is not used for plain text-to-image requests.".to_string()
    } else if video {
        "Video workflow.".to_string()
    } else {
        "No prompt box was found in this workflow.".to_string()
    };
    Some(FoundWorkflow {
        name,
        path: path_s,
        folder: folder.to_string(),
        format: "api".to_string(),
        kind: kind.to_string(),
        auto_usable: auto,
        note,
    })
}

fn push_json_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
                && !p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with('.'))
        })
        .collect();
    files.sort();
    out.extend(files);
}

/// Folders that may hold the user's saved ComfyUI workflows.
fn workflow_search_dirs(comfy_dir: Option<&Path>) -> Vec<(PathBuf, String)> {
    let mut dirs: Vec<(PathBuf, String)> = Vec::new();
    let mut add = |p: PathBuf, label: &str| {
        if p.is_dir() && !dirs.iter().any(|(d, _)| d == &p) {
            dirs.push((p, label.to_string()));
        }
    };
    if let Some(dir) = comfy_dir {
        for base in [dir.to_path_buf(), dir.join("ComfyUI")] {
            let user = base.join("user");
            if let Ok(rd) = std::fs::read_dir(&user) {
                let mut profiles: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                profiles.sort();
                // default profile first
                profiles.sort_by_key(|p| p.file_name().map(|n| n != "default").unwrap_or(true));
                for prof in profiles {
                    add(prof.join("workflows"), "ComfyUI saved workflows");
                }
            }
            add(base.join("workflows"), "ComfyUI folder");
            add(base.clone(), "Configured ComfyUI folder");
        }
        // Sibling folders next to the ComfyUI install whose name contains "setup" or "workflow".
        let mut root = dir.to_path_buf();
        let named_comfy = |p: &Path| p.file_name().map(|n| n == "ComfyUI").unwrap_or(false);
        if named_comfy(&root) && root.parent().map(named_comfy).unwrap_or(false) {
            root = root.parent().map(Path::to_path_buf).unwrap_or(root);
        }
        if let Some(parent) = root.parent().map(Path::to_path_buf) {
            if let Ok(rd) = std::fs::read_dir(&parent) {
                let mut sibs: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir() && p != &root)
                    .filter(|p| {
                        let n = p
                            .file_name()
                            .map(|n| n.to_string_lossy().to_ascii_lowercase())
                            .unwrap_or_default();
                        n.contains("setup") || n.contains("workflow")
                    })
                    .collect();
                sibs.sort();
                for s in sibs.into_iter().take(60) {
                    let label = format!(
                        "Nearby folder {}",
                        s.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
                    );
                    add(s, &label);
                }
            }
        }
    }
    dirs
}

/// List workflows the user already has. Read-only.
pub fn list_found_workflows(home: &Path, comfyui_dir_override: Option<&Path>) -> Vec<FoundWorkflow> {
    let comfy_dir = comfyui_dir_override
        .map(Path::to_path_buf)
        .or_else(|| discover_comfyui_dir(home));
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (dir, label) in workflow_search_dirs(comfy_dir.as_deref()) {
        let mut files = Vec::new();
        push_json_files(&dir, &mut files);
        for f in files {
            let key = f.to_string_lossy().to_string();
            if !seen.insert(key) {
                continue;
            }
            if let Some(w) = classify_workflow_file(&f, &label) {
                out.push(w);
            }
        }
    }
    out
}

fn widget_input_type(spec: &serde_json::Value) -> Option<String> {
    let arr = spec.as_array()?;
    let first = arr.first()?;
    if first.is_array() {
        return Some("COMBO".to_string());
    }
    let t = first.as_str()?;
    if matches!(t, "INT" | "FLOAT" | "STRING" | "BOOLEAN" | "COMBO") {
        return Some(t.to_string());
    }
    // Custom widget types declare themselves in the options.
    if arr.get(1).and_then(|o| o.get("widget")).is_some()
        || arr.get(1).and_then(|o| o.as_str()).is_some()
    {
        return Some(t.to_string());
    }
    None
}

/// Convert a ComfyUI editor-format workflow to API format using /object_info.
/// Conservative: fails (rather than guessing) on subgraphs, bypassed nodes,
/// unknown node types, or widget counts that do not line up.
pub fn convert_ui_workflow_to_api(
    ui: &serde_json::Value,
    object_info: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let nodes = ui
        .get("nodes")
        .and_then(|n| n.as_array())
        .ok_or_else(|| "Not a ComfyUI editor-format workflow.".to_string())?;
    if ui
        .get("definitions")
        .and_then(|d| d.get("subgraphs"))
        .and_then(|s| s.as_array())
        .is_some_and(|s| !s.is_empty())
    {
        return Err("This workflow uses subgraphs, which OSminiAI can't convert yet.".to_string());
    }
    let links = ui
        .get("links")
        .and_then(|l| l.as_array())
        .cloned()
        .unwrap_or_default();
    let mut link_src: std::collections::HashMap<i64, (String, u64)> = std::collections::HashMap::new();
    for l in &links {
        let Some(a) = l.as_array() else { continue };
        if a.len() < 5 {
            continue;
        }
        let (Some(id), origin, Some(slot)) = (a[0].as_i64(), &a[1], a[2].as_u64()) else {
            continue;
        };
        let origin_s = match origin {
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::String(s) => s.clone(),
            _ => continue,
        };
        link_src.insert(id, (origin_s, slot));
    }
    let id_of = |n: &serde_json::Value| -> String {
        match n.get("id") {
            Some(serde_json::Value::Number(x)) => x.to_string(),
            Some(serde_json::Value::String(s)) => s.clone(),
            _ => String::new(),
        }
    };
    for n in nodes {
        let t = n.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if matches!(t, "Reroute" | "PrimitiveNode" | "Note" | "MarkdownNote") {
            if t == "Reroute" || t == "PrimitiveNode" {
                return Err(format!(
                    "This workflow uses {t} nodes, which OSminiAI can't convert yet."
                ));
            }
        }
        let mode = n.get("mode").and_then(|m| m.as_i64()).unwrap_or(0);
        if mode == 2 || mode == 4 {
            return Err(
                "This workflow has muted or bypassed nodes, which OSminiAI can't convert reliably."
                    .to_string(),
            );
        }
    }
    let mut out = serde_json::Map::new();
    for n in nodes {
        let t = n.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if matches!(t, "Note" | "MarkdownNote") {
            continue;
        }
        let id = id_of(n);
        let info = object_info.get(t).ok_or_else(|| {
            format!("ComfyUI does not know the node type '{t}', so this workflow can't be converted.")
        })?;
        let input = info.get("input");
        let order = info.get("input_order");
        let mut names: Vec<(String, bool)> = Vec::new();
        for section in ["required", "optional"] {
            let sec = input.and_then(|i| i.get(section)).and_then(|s| s.as_object());
            let ordered: Vec<String> = order
                .and_then(|o| o.get(section))
                .and_then(|o| o.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            if ordered.is_empty() && sec.is_some_and(|s| !s.is_empty()) {
                return Err(format!(
                    "ComfyUI did not report the input order for '{t}', so this workflow can't be converted reliably."
                ));
            }
            for nm in ordered {
                names.push((nm, section == "optional"));
            }
        }
        let mut widgets: Vec<serde_json::Value> = match n.get("widgets_values") {
            Some(serde_json::Value::Array(a)) => a.clone(),
            Some(serde_json::Value::Object(o)) => {
                // Newer format: named widgets.
                let mut inputs = serde_json::Map::new();
                for (k, v) in o {
                    inputs.insert(k.clone(), v.clone());
                }
                let _ = inputs;
                Vec::new()
            }
            _ => Vec::new(),
        };
        let named_widgets = n.get("widgets_values").and_then(|w| w.as_object()).cloned();
        let node_inputs = n.get("inputs").and_then(|i| i.as_array()).cloned().unwrap_or_default();
        let mut api_inputs = serde_json::Map::new();
        let mut wi = 0usize;
        for (nm, _optional) in &names {
            let spec = input
                .and_then(|i| i.get("required").and_then(|r| r.get(nm)).or_else(|| i.get("optional").and_then(|r| r.get(nm))));
            let Some(spec) = spec else { continue };
            // Link on this input?
            let linked = node_inputs.iter().find(|ni| {
                ni.get("name").and_then(|x| x.as_str()) == Some(nm.as_str())
            });
            let link_id = linked.and_then(|ni| ni.get("link")).and_then(|l| l.as_i64());
            let wtype = widget_input_type(spec);
            if let Some(lid) = link_id {
                if let Some((src, slot)) = link_src.get(&lid) {
                    api_inputs.insert(nm.clone(), json!([src, slot]));
                }
                if wtype.is_some() && linked.is_some_and(|ni| ni.get("widget").is_some()) {
                    // converted widget still occupies a slot
                    wi += 1;
                    let ctrl = spec.as_array().and_then(|a| a.get(1)).and_then(|o| o.get("control_after_generate")).and_then(|b| b.as_bool()).unwrap_or(false)
                        || matches!(nm.as_str(), "seed" | "noise_seed");
                    if ctrl {
                        wi += 1;
                    }
                }
                continue;
            }
            if let Some(wt) = wtype {
                if let Some(named) = &named_widgets {
                    if let Some(v) = named.get(nm) {
                        api_inputs.insert(nm.clone(), v.clone());
                    }
                    continue;
                }
                if wi >= widgets.len() {
                    let has_default = spec.as_array().and_then(|a| a.get(1)).and_then(|o| o.get("default")).is_some();
                    if has_default || *_optional {
                        continue;
                    }
                    return Err(format!(
                        "Widget values for '{t}' do not match this ComfyUI version, so this workflow can't be converted reliably."
                    ));
                }
                let v = widgets[wi].clone();
                wi += 1;
                let ctrl = spec.as_array().and_then(|a| a.get(1)).and_then(|o| o.get("control_after_generate")).and_then(|b| b.as_bool()).unwrap_or(false)
                    || ((wt == "INT") && matches!(nm.as_str(), "seed" | "noise_seed"));
                if ctrl {
                    wi += 1;
                }
                // Upload buttons add a widget value after the file name.
                let upload = spec.as_array().and_then(|a| a.get(1)).map(|o| {
                    o.get("image_upload").is_some() || o.get("video_upload").is_some() || o.get("audio_upload").is_some()
                }).unwrap_or(false);
                if upload {
                    wi += 1;
                }
                api_inputs.insert(nm.clone(), v);
            }
        }
        let _ = &mut widgets;
        if named_widgets.is_none() && wi < widgets.len() {
            // Extra values are usually harmless UI-only state, but a mismatch means
            // the mapping could be shifted; refuse rather than guess.
            return Err(format!(
                "Widget values for '{t}' do not match this ComfyUI version ({} unused), so this workflow can't be converted reliably.",
                widgets.len() - wi
            ));
        }
        let mut node = serde_json::Map::new();
        node.insert("class_type".to_string(), json!(t));
        node.insert("inputs".to_string(), serde_json::Value::Object(api_inputs));
        if let Some(title) = n.get("title").and_then(|x| x.as_str()) {
            node.insert("_meta".to_string(), json!({ "title": title }));
        }
        out.insert(id, serde_json::Value::Object(node));
    }
    Ok(serde_json::Value::Object(out))
}

async fn fetch_comfy_object_info(base: &str) -> Option<serde_json::Value> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(20))
        .build()
        .ok()?;
    let url = format!("{}/object_info", base.trim_end_matches('/'));
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<serde_json::Value>().await.ok()
}

/// Pick a workflow the user already has for this category.
/// Returns (label, path to an API-format file, mapping). UI-format files are
/// converted through the running ComfyUI and the converted copy is written
/// inside the OSminiAI home (never next to the user's file).
async fn pick_found_workflow(
    home: &Path,
    category: ModelCategory,
    comfyui_dir_override: Option<PathBuf>,
    comfyui_base: &str,
    saved_dir: Option<String>,
    vram_mb: u64,
) -> Option<(String, PathBuf, CustomWorkflowMapping)> {
    let home_c = home.to_path_buf();
    let found = tokio::task::spawn_blocking(move || {
        list_found_workflows(&home_c, comfyui_dir_override.as_deref())
    })
    .await
    .unwrap_or_default();
    let want = category.as_str();
    let candidates: Vec<FoundWorkflow> = found
        .into_iter()
        .filter(|w| w.kind == want)
        .collect();
    if let Some(w) = candidates.iter().find(|w| w.format == "api" && w.auto_usable) {
        return Some((
            format!("custom:{}", w.name),
            PathBuf::from(&w.path),
            CustomWorkflowMapping::default(),
        ));
    }
    let ui: Vec<FoundWorkflow> = candidates
        .iter()
        .filter(|w| w.format == "ui")
        .cloned()
        .collect();
    if ui.is_empty() {
        return None;
    }
    // Need a running ComfyUI for /object_info; start it if it is installed.
    let mut base = comfyui_base.to_string();
    if !check_comfyui_reachable(&base).await {
        let started = crate::comfy_launcher::ensure_comfyui_running(
            &base,
            home,
            saved_dir.as_deref(),
            vram_mb,
            Duration::from_secs(90),
            || {},
        )
        .await
        .ok()?;
        base = started.effective_url(&base).to_string();
    }
    let info = fetch_comfy_object_info(&base).await?;
    for w in ui {
        let Ok(text) = std::fs::read_to_string(&w.path) else {
            continue;
        };
        let Ok(raw) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let Ok(api) = convert_ui_workflow_to_api(&raw, &info) else {
            continue;
        };
        if patch_custom_workflow(&api, "probe", None, 1, &CustomWorkflowMapping::default()).is_err() {
            continue;
        }
        if let Some(g) = api.as_object() {
            if api_needs_input_image(g) {
                continue;
            }
        }
        let dir = home.join("found-workflows");
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let safe: String = w
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let dest = dir.join(format!("{safe}.api.json"));
        if std::fs::write(&dest, serde_json::to_vec_pretty(&api).unwrap_or_default()).is_err() {
            continue;
        }
        return Some((
            format!("custom:{}", w.name),
            dest,
            CustomWorkflowMapping::default(),
        ));
    }
    None
}

pub async fn api_found_workflows(State(state): State<DashboardState>) -> Json<serde_json::Value> {
    let home = state.kernel.config().home.clone();
    let prefs = load_prefs(&home);
    let saved = prefs.comfyui_dir.clone().map(PathBuf::from);
    let found = tokio::task::spawn_blocking(move || list_found_workflows(&home, saved.as_deref()))
        .await
        .unwrap_or_default();
    Json(json!({ "workflows": found }))
}

/// True when the cloud step could only run on a paid service (no free provider
/// would be tried first), so the user must choose before any paid approval.
fn cloud_would_be_paid_only(
    home: &Path,
    prefs: &LocalModelsPrefs,
    req: &MediaGenerateRequest,
    allow_ambient_sources: bool,
) -> bool {
    let providers =
        crate::cloud_media::cloud_media_providers_with(home, prefs, allow_ambient_sources);
    let cat = req.category.as_str();
    let supports = |p: &&crate::cloud_media::CloudMediaProviderInfo| {
        p.configured && p.categories.iter().any(|c| c == cat)
    };
    if let Some(id) = req
        .cloud_provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return providers
            .iter()
            .filter(supports)
            .find(|p| p.id.eq_ignore_ascii_case(id))
            .map(|p| !p.free_tier)
            .unwrap_or(false);
    }
    let any_free = providers.iter().filter(supports).any(|p| p.free_tier);
    let any_paid = providers.iter().filter(supports).any(|p| !p.free_tier);
    !any_free && any_paid
}

fn media_choice_response(
    home: &Path,
    prefs: &LocalModelsPrefs,
    req: &MediaGenerateRequest,
    hw: &HardwareProfile,
    allow_ambient_sources: bool,
    comfyui_dir_override: Option<&Path>,
) -> (StatusCode, serde_json::Value) {
    let found = list_found_workflows(home, comfyui_dir_override);
    let providers =
        crate::cloud_media::cloud_media_providers_with(home, prefs, allow_ambient_sources);
    let cat = req.category.as_str();
    let paid = providers
        .iter()
        .find(|p| p.configured && !p.free_tier && p.categories.iter().any(|c| c == cat));
    let paid_cost = paid.and_then(|p| {
        if req.category == ModelCategory::Video {
            p.estimated_video_cost_usd
        } else {
            p.estimated_image_cost_usd
        }
    });
    let free_configured = providers
        .iter()
        .any(|p| p.configured && p.free_tier && p.categories.iter().any(|c| c == cat));
    let recs = recommend_for_hardware(hw, &[]);
    let rec = if req.category == ModelCategory::Video {
        &recs.video
    } else {
        &recs.image
    };
    let local = rec.recommended.as_ref().map(|m| {
        json!({
            "model_id": m.id,
            "name": m.name,
            "download_gb": m.download_gb,
            "fits_disk": rec.enough_disk,
            "free_disk_gb": (hw.free_disk_mb as f64 / 1024.0 * 10.0).round() / 10.0,
        })
    });
    let what = if req.category == ModelCategory::Video { "video" } else { "image" };
    (
        StatusCode::OK,
        json!({
            "ok": false,
            "status": "needs_media_choice",
            "needs_media_choice": true,
            "category": cat,
            "prompt": req.prompt,
            "agent_id": req.agent_id,
            "found_workflows": found,
            "local_setup": local,
            "free_service_configured": free_configured,
            "paid": paid.map(|p| json!({
                "provider": p.id,
                "name": p.name,
                "estimated_cost_usd": paid_cost,
            })),
            "message": format!(
                "No {what} maker is ready yet. Choose how to make this {what}: use a ComfyUI workflow already on this PC, set it up on this PC, connect a free service, or use a paid online service. Nothing paid happens until you choose it and approve it."
            ),
        }),
    )
}

static PENDING_MEDIA_CHOICES: std::sync::Mutex<Vec<serde_json::Value>> =
    std::sync::Mutex::new(Vec::new());

fn remember_media_choice(choice: &serde_json::Value) {
    if let Ok(mut list) = PENDING_MEDIA_CHOICES.lock() {
        let agent = choice.get("agent_id").cloned().unwrap_or(serde_json::Value::Null);
        let cat = choice.get("category").cloned().unwrap_or(serde_json::Value::Null);
        list.retain(|c| {
            !(c.get("agent_id").cloned().unwrap_or(serde_json::Value::Null) == agent
                && c.get("category").cloned().unwrap_or(serde_json::Value::Null) == cat)
        });
        let mut c = choice.clone();
        c["created_ms"] = json!(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0));
        list.push(c);
        if list.len() > 20 {
            list.remove(0);
        }
    }
}

fn pending_media_choices_for(agent_id: Option<&str>) -> Vec<serde_json::Value> {
    PENDING_MEDIA_CHOICES
        .lock()
        .map(|list| {
            list.iter()
                .filter(|c| match agent_id {
                    Some(a) => c.get("agent_id").and_then(|v| v.as_str()) == Some(a)
                        || c.get("agent_id").map(|v| v.is_null()).unwrap_or(true),
                    None => true,
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}


fn remember_and_return_media_choice(
    resp: (StatusCode, serde_json::Value),
) -> (StatusCode, serde_json::Value) {
    remember_media_choice(&resp.1);
    resp
}

/// If `path` is an editor-format workflow, convert it with the running ComfyUI's
/// /object_info and return the converted copy inside the OSminiAI home.
/// The user's file is only read.
async fn convert_ui_workflow_file_if_needed(
    home: &Path,
    path: &Path,
    comfyui_base: &str,
) -> Option<PathBuf> {
    let text = std::fs::read_to_string(path).ok()?;
    let raw: serde_json::Value = serde_json::from_str(&text).ok()?;
    raw.get("nodes").and_then(|n| n.as_array())?;
    let info = fetch_comfy_object_info(comfyui_base).await?;
    let api = convert_ui_workflow_to_api(&raw, &info).ok()?;
    let dir = home.join("found-workflows");
    std::fs::create_dir_all(&dir).ok()?;
    let stem = path.file_stem()?.to_string_lossy().to_string();
    let safe: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dest = dir.join(format!("{safe}.api.json"));
    std::fs::write(&dest, serde_json::to_vec_pretty(&api).ok()?).ok()?;
    Some(dest)
}


fn enrich_cloud_choice_if_needed(
    resp: (StatusCode, serde_json::Value),
    home: &Path,
    prefs: &LocalModelsPrefs,
    req: &MediaGenerateRequest,
    hw: &HardwareProfile,
    allow_ambient_sources: bool,
    comfyui_dir_override: Option<&Path>,
) -> (StatusCode, serde_json::Value) {
    if resp.1.get("needs_media_choice").and_then(|v| v.as_bool()) == Some(true) {
        let mut full = media_choice_response(
            home,
            prefs,
            req,
            hw,
            allow_ambient_sources,
            comfyui_dir_override,
        );
        if let Some(msg) = resp.1.get("message").cloned() {
            full.1["message"] = msg;
        }
        if let Some(ff) = resp.1.get("free_provider_failed").cloned() {
            full.1["free_provider_failed"] = ff;
        }
        if let Some(fe) = resp.1.get("free_provider_error").cloned() {
            full.1["free_provider_error"] = fe;
        }
        return remember_and_return_media_choice(full);
    }
    resp
}

#[cfg(test)]
mod found_workflow_tests {
    use super::*;

    fn sample_object_info() -> serde_json::Value {
        json!({
            "CLIPLoaderGGUF": {"input": {"required": {"clip_name": [["a.gguf"]], "type": [["qwen_image"]]}}, "input_order": {"required": ["clip_name", "type"]}},
            "VAELoader": {"input": {"required": {"vae_name": [["v.safetensors"]]}}, "input_order": {"required": ["vae_name"]}},
            "TextEncodeQwenImage21": {"input": {"required": {"clip": ["CLIP"], "prompt": ["STRING", {"multiline": true}], "negative_prompt": ["STRING", {"multiline": true}], "resolution": ["INT", {"default": 1024}]}, "optional": {"images.image_1": ["IMAGE"], "images.image_2": ["IMAGE"], "vae": ["VAE"]}}, "input_order": {"required": ["clip", "prompt", "negative_prompt", "resolution"], "optional": ["images.image_1", "images.image_2", "vae"]}},
            "EmptyLatentImage": {"input": {"required": {"width": ["INT", {"default": 1024}], "height": ["INT", {"default": 1024}], "batch_size": ["INT", {"default": 1}]}}, "input_order": {"required": ["width", "height", "batch_size"]}},
            "UnetLoaderGGUF": {"input": {"required": {"unet_name": [["u.gguf"]]}}, "input_order": {"required": ["unet_name"]}},
            "LoraLoaderBypassModelOnly": {"input": {"required": {"model": ["MODEL"], "lora_name": [["l.safetensors"]], "strength_model": ["FLOAT", {"default": 1.0}]}}, "input_order": {"required": ["model", "lora_name", "strength_model"]}},
            "QwenImage21Cache": {"input": {"required": {"model": ["MODEL"], "device": [["auto", "gpu"]], "dtype": [["default"]]}}, "input_order": {"required": ["model", "device", "dtype"]}},
            "ModelSamplingFlux": {"input": {"required": {"model": ["MODEL"], "max_shift": ["FLOAT", {"default": 1.15}], "base_shift": ["FLOAT", {"default": 0.5}], "width": ["INT", {"default": 1024}], "height": ["INT", {"default": 1024}]}}, "input_order": {"required": ["model", "max_shift", "base_shift", "width", "height"]}},
            "KSampler": {"input": {"required": {"model": ["MODEL"], "seed": ["INT", {"default": 0, "control_after_generate": true}], "steps": ["INT", {"default": 20}], "cfg": ["FLOAT", {"default": 8.0}], "sampler_name": [["er_sde"]], "scheduler": [["simple"]], "denoise": ["FLOAT", {"default": 1.0}], "positive": ["CONDITIONING"], "negative": ["CONDITIONING"], "latent_image": ["LATENT"]}}, "input_order": {"required": ["model", "seed", "steps", "cfg", "sampler_name", "scheduler", "denoise", "positive", "negative", "latent_image"]}},
            "VAEDecode": {"input": {"required": {"samples": ["LATENT"], "vae": ["VAE"]}}, "input_order": {"required": ["samples", "vae"]}},
            "SaveImage": {"input": {"required": {"images": ["IMAGE"], "filename_prefix": ["STRING", {"default": "ComfyUI"}]}}, "input_order": {"required": ["images", "filename_prefix"]}}
        })
    }

    #[test]
    fn converts_ui_txt2img_to_match_api_export() {
        let ui: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/generic_ui_txt2img.json"
        ))
        .unwrap();
        let api: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/generic_api_txt2img.json"
        ))
        .unwrap();
        let converted = convert_ui_workflow_to_api(&ui, &sample_object_info()).expect("convert");
        let c = converted.as_object().unwrap();
        let a = api.as_object().unwrap();
        assert_eq!(c.len(), a.len());
        for (id, node) in a {
            let got = c.get(id).unwrap_or_else(|| panic!("missing node {id}"));
            assert_eq!(got["class_type"], node["class_type"], "node {id}");
            let want_inputs = node["inputs"].as_object().unwrap();
            for (k, v) in want_inputs {
                if id == "14" && k == "seed" {
                    continue; // seed differs between the two saved copies
                }
                assert_eq!(&got["inputs"][k], v, "node {id} input {k}");
            }
        }
        eprintln!("PATCH {:?}", patch_custom_workflow(
            &converted,
            "a cat",
            None,
            7,
            &CustomWorkflowMapping::default()
        ));
    }

    #[test]
    fn classifies_api_and_ui_workflows() {
        let dir = tempfile::tempdir().unwrap();
        let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        for name in [
            "generic_ui_txt2img.json",
            "generic_ui_simple_txt2img.json",
            "generic_api_txt2img.json",
        ] {
            std::fs::copy(fx.join(name), dir.path().join(name)).unwrap();
        }
        let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("generic_api_txt2img.json")).unwrap()).unwrap();
        eprintln!("APIPATCH {:?}", patch_custom_workflow(&raw, "a cat", None, 7, &CustomWorkflowMapping::default()));
        let api = classify_workflow_file(&dir.path().join("generic_api_txt2img.json"), "t").unwrap();
        assert_eq!(api.format, "api");
        assert_eq!(api.kind, "image");
        assert!(api.auto_usable);
        let ui = classify_workflow_file(&dir.path().join("generic_ui_txt2img.json"), "t").unwrap();
        assert_eq!(ui.format, "ui");
        assert!(!ui.auto_usable);
    }
}
