use super::{providers::*, resources::*, *};
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobType {
    Coding,
    Writing,
    Vision,
    LongContext,
    QuickReply,
}
pub fn classify_job(task: &str, n: usize) -> JobType {
    let t = task.to_lowercase();
    let has = |words: &str| {
        t.split(|c: char| !c.is_alphanumeric())
            .any(|w| words.split_whitespace().any(|s| s == w))
    };
    let long_document = has("summarize summarizing summarise read reading review analyze")
        && has("log logs transcript transcripts document documents doc docs book report")
        && (has("long large entire huge full logs transcripts transcript") || t.contains("summar"));
    let quick = [
        "quick reply",
        "short reply",
        "yes/no",
        "yes or no",
        "quick check",
        "short check",
        "reply briefly",
    ];
    let coding = has(concat!(
        "code coding debug bug bugs rust python javascript typescript refactor test tests ",
        "compile function api sql css html cargo compiler patch implement script program"
    ));
    if has("screenshot screenshots image images photo photos diagram ocr picture vision") {
        JobType::Vision
    } else if n >= 32000 || long_document {
        JobType::LongContext
    } else if coding {
        JobType::Coding
    } else if t.chars().count() <= 160
        && (has("status ping") || quick.iter().any(|s| t.contains(s)))
    {
        JobType::QuickReply
    } else {
        JobType::Writing
    }
}
pub fn explicit(task: &str) -> bool {
    let t = task.to_lowercase();
    [
        "nsfw",
        "explicit sexual",
        "sexually explicit",
        "erotica",
        "porn",
        "nude",
        "adult content",
        "explicit content",
    ]
    .iter()
    .any(|w| t.contains(w))
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelPick {
    pub provider_id: String,
    pub provider_name: String,
    pub model: String,
    pub base_url: String,
    pub free: bool,
    pub is_local: bool,
    pub pinned: bool,
    pub job_type: JobType,
    pub pc_state: String,
    pub reason: String,
    pub activity_line: String,
}
pub fn record_pick_activity(k: &Kernel, bot: Option<&str>, p: &ModelPick) {
    k.record(
        "model_pick",
        Some(k.default_session()),
        &p.activity_line,
        json!({"bot":bot,"provider_id":p.provider_id,"model":p.model,"job_type":p.job_type}),
    );
}
pub(super) fn pc(s: &ResourceSnapshot, c: &LocalSettings) -> &'static str {
    if c.policy == LocalPolicy::Never {
        "local_disabled"
    } else if s.busy(c).is_some() {
        "busy"
    } else {
        "idle"
    }
}
pub(crate) fn describe(
    p: &Provider,
    model: &str,
    job: JobType,
    pinned: bool,
    state: &str,
    local_reason: Option<&str>,
) -> ModelPick {
    let label = match job {
        JobType::Coding => "coding",
        JobType::Writing => "writing",
        JobType::Vision => "vision",
        JobType::QuickReply => "a quick reply",
        JobType::LongContext => "a long document",
    };
    let cost = if p.is_local {
        model
    } else if p.free {
        "free"
    } else {
        "paid"
    };
    let reason = if pinned {
        format!("Using pinned model {model} on {} for {label}", p.name)
    } else {
        let load = match state {
            "local_disabled" => "local models are disabled",
            "busy" => "your PC is busy",
            _ => "your PC is idle",
        };
        // Only show known explanations. Busy details may include private app names.
        let load = match local_reason
            .filter(|_| !p.is_local)
            .map(|r| r.split(',').next().unwrap_or_default())
        {
            Some("Not enough free VRAM for local models") => {
                "there isn't enough free VRAM for a local model"
            }
            Some("Not enough free RAM for local models" | "Free RAM is low") => {
                "there isn't enough free RAM for a local model"
            }
            Some("Local models need more context") => {
                "the task needs more context than local models can handle"
            }
            Some("No local models available") => "no local models are available",
            _ => load,
        };
        format!("Picked {} ({cost}) for {label}; {load}", p.name)
    };
    ModelPick {
        provider_id: p.id.clone(),
        provider_name: p.name.clone(),
        model: model.into(),
        base_url: p.base_url.clone(),
        free: p.free,
        is_local: p.is_local,
        pinned,
        job_type: job,
        pc_state: state.into(),
        activity_line: reason.lines().collect::<Vec<_>>().join(" "),
        reason,
    }
}
pub(super) fn job(task: &str, n: usize, j: Option<&str>) -> Result<JobType> {
    match j {
        None => Ok(classify_job(task, n)),
        Some(v) => serde_json::from_value(json!(v))
            .map_err(|_| OsMiniError::Invalid("Unknown job type".into())),
    }
}
pub(super) fn pin(m: Option<&str>) -> Option<&str> {
    m.map(str::trim)
        .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("auto"))
}
pub(super) fn rank(
    ps: &mut [Provider],
    models: &mut Vec<InstalledLocalModel>,
    job: JobType,
    pin: Option<&str>,
) {
    for p in ps.iter_mut() {
        if let Some(name) = pin.filter(|n| *n != p.id) {
            let model = name.strip_prefix(&format!("{}:", p.id)).unwrap_or(name);
            if model.is_empty()
                || !(model == p.model
                    || p.fast_model.as_deref() == Some(model)
                    || models
                        .iter()
                        .any(|m| m.provider_id == p.id && m.name == model))
            {
                p.enabled = false;
                continue;
            }
            p.model = model.into();
            p.fast_model = None;
            models.retain(|m| m.provider_id != p.id || m.name == model);
        } else if job == JobType::QuickReply {
            if let Some(f) = &p.fast_model {
                p.model = f.clone()
            }
        }
    }
    // A configured alias may differ from the name returned by the local server.
    for p in ps.iter().filter(|p| p.is_local && !p.model.is_empty()) {
        if models.iter().any(|m| m.provider_id == p.id) {
            models.retain(|m| m.provider_id != p.id || m.name == p.model);
            if !models.iter().any(|m| m.provider_id == p.id) {
                models.push(InstalledLocalModel {
                    provider_id: p.id.clone(),
                    name: p.model.clone(),
                    size_mb: None,
                    context_tokens: None,
                });
            }
        }
    }
    apply_models(ps, models);
    ps.sort_by_key(|p| {
        (
            !p.free,
            match job {
                JobType::LongContext => usize::MAX - p.context_window,
                JobType::QuickReply => p.fast_model.is_none() as usize,
                JobType::Vision => {
                    !(p.id == "gemini" || p.model.contains("vision") || p.model.contains("llava"))
                        as usize
                }
                JobType::Coding => !(p.id == "kilo" || p.model.contains("coder")) as usize,
                JobType::Writing => 0,
            },
        )
    });
}
pub(super) fn step(job: JobType) -> StepKind {
    match job {
        JobType::Coding => StepKind::Code,
        JobType::Vision => StepKind::Vision,
        JobType::LongContext => StepKind::Summarize,
        _ => StepKind::Short,
    }
}

pub(super) fn route_local(
    eligible: &mut Vec<(usize, &Provider)>,
    snapshot: &ResourceSnapshot,
    loaded: &[LoadedModel],
    settings: &LocalSettings,
    models: &[InstalledLocalModel],
    kind: StepKind,
    min: usize,
) -> LocalDecision {
    let available: Vec<_> = models
        .iter()
        .filter(|m| {
            eligible
                .iter()
                .any(|(_, p)| p.is_local && p.id == m.provider_id)
        })
        .cloned()
        .collect();
    let mut decision = if loaded.is_empty() {
        evaluate_local_routing(snapshot, settings, &available, kind, min)
    } else {
        evaluate_loaded(snapshot, settings, &available, kind, min, loaded)
    };
    let compatible = |m: &&InstalledLocalModel| m.context_tokens.is_none_or(|n| n >= min);
    eligible.retain(|(_, p)| {
        !p.is_local
            || decision.allow_local_fallback
                && available
                    .iter()
                    .filter(compatible)
                    .any(|m| m.provider_id == p.id)
    });
    eligible.sort_by_key(|(_, p)| {
        let preferred = decision
            .selected_model
            .as_ref()
            .is_some_and(|m| m.provider_id == p.id);
        (!p.free, p.is_local != decision.prefer_local, !preferred)
    });
    if let Some((_, p)) = eligible.first().filter(|(_, p)| p.is_local) {
        if decision.selected_model.is_none() {
            decision.selected_model = available
                .iter()
                .filter(compatible)
                .find(|m| m.provider_id == p.id)
                .cloned();
        }
        if !decision.prefer_local {
            decision.reason = format!(
                "Online providers unavailable, trying {} as a fallback",
                p.name
            );
        }
    }
    decision
}

pub async fn pick(k: &Kernel, c: &RunConfig) -> Result<ModelPick> {
    Ok(resolve(k, c).await?.0)
}
pub(crate) async fn resolve(k: &Kernel, c: &RunConfig) -> Result<(ModelPick, Provider)> {
    let home = &k.config().home;
    if c.goal.trim().is_empty() {
        return Err(OsMiniError::Invalid("Missing task".into()));
    }
    let cfg = Settings::read(home)?;
    let mut ps = c.providers.clone().unwrap_or_else(|| cfg.configured());
    let mut models = if cfg.local.policy == LocalPolicy::Never {
        vec![]
    } else if let Some(ms) = &c.installed_models {
        ms.clone()
    } else {
        discover(&ps).await
    };
    let n = c.min_context_tokens.max(context::estimate_tokens(&c.goal));
    let job = job(&c.goal, n, c.job_type.as_deref())?;
    let pin = pin(c.model.as_deref());
    rank(&mut ps, &mut models, job, pin);
    let mut stats: std::collections::BTreeMap<String, Health> =
        load(&home.join("agent_provider_health.json"))?;
    let explicit = c.explicit.unwrap_or_else(|| explicit(&c.goal));
    let mut eligible: Vec<_> = ps
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.select(
                stats.entry(p.id.clone()).or_default(),
                TaskKind::Plan,
                n,
                cfg.allow_paid,
                explicit,
            )
            .is_some()
        })
        .collect();
    let names = cfg.local.heavy_app_names.clone();
    let mut snap = if cfg.local.policy == LocalPolicy::Never {
        ResourceSnapshot::default()
    } else if let Some(f) = &c.resource_probe {
        f()
    } else {
        tokio::task::spawn_blocking(move || probe_with_names(&names))
            .await
            .unwrap_or_default()
    };
    let loaded = runner::routing_load(
        &eligible,
        &mut snap,
        &cfg.local,
        &home.join("agent_local_end.json"),
    )
    .await;
    let kind = step(job);
    let d = route_local(&mut eligible, &snap, &loaded, &cfg.local, &models, kind, n);
    let mut p = eligible
        .first()
        .ok_or_else(|| {
            OsMiniError::Invalid(
                "No eligible model. Check the pin, keys and provider settings.".into(),
            )
        })?
        .1
        .clone();
    if let Some(m) = d.selected_model.filter(|m| m.provider_id == p.id) {
        if p.is_local && p.id == "ollama" {
            let limit = p.context_window.min(m.context_tokens.unwrap_or(usize::MAX));
            let need = n.saturating_add(2048 + 128);
            p.context_window = loaded
                .iter()
                .find(|l| l.name == m.name && l.size > 0)
                .and_then(|l| l.context_length)
                .filter(|ctx| *ctx >= need && *ctx <= limit)
                .unwrap_or_else(|| need.max(8192).min(limit));
        }
        p.model = m.name
    }
    Ok((
        describe(
            &p,
            &p.model,
            job,
            pin.is_some(),
            pc(&snap, &cfg.local),
            Some(&d.reason),
        ),
        p,
    ))
}

pub(crate) async fn skill(k: &Kernel, args: &Value) -> Result<Value> {
    let goal = ["task", "prompt"]
        .iter()
        .filter_map(|field| args[*field].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let v = args;
    let mut c = RunConfig {
        goal,
        providers: Some(Settings::read(&k.config().home)?.configured()),
        bot: v["bot"].as_str().map(str::to_owned),
        model: v["model"].as_str().map(str::to_owned),
        job_type: v["job_type"].as_str().map(str::to_owned),
        explicit: v["explicit"].as_bool(),
        ..Default::default()
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(45))
        .build()?;
    let path = k.config().home.join("agent_provider_health.json");
    let mut last = None;
    loop {
        let (pick, p) = match resolve(k, &c).await {
            Ok(selected) => selected,
            Err(e) if last.is_none() => return Err(e),
            Err(_) => {
                return Ok(
                    json!({"pick":last,"answer":null,"error":"No answer available from eligible models"}),
                )
            }
        };
        record_pick_activity(k, c.bot.as_deref(), &pick);
        if args["pick_only"] == true {
            return Ok(json!(pick));
        }
        let mut body =
            json!({"model":p.model,"messages":[{"role":"user","content":c.goal}],"stream":false});
        if p.is_local && p.id == "ollama" {
            body["options"] = json!({"num_ctx":p.context_window});
        }
        let (code, retry, mut reply) = runner::request(&client, &p, &body)
            .await
            .unwrap_or_default();
        if p.id == "ollama" {
            reply = ollama::normalize(reply)
        }
        let refused = is_refusal_response(code, &reply);
        let answer = reply["choices"][0]["message"]["content"]
            .as_str()
            .filter(|a| !refused && (200..300).contains(&code) && !a.trim().is_empty());
        runner::update(&path, &p.id, |h| {
            h.requests = h.requests.saturating_add(1);
            h.tokens = h
                .tokens
                .saturating_add(reply["usage"]["total_tokens"].as_u64().unwrap_or_default());
            if !refused && answer.is_none() {
                h.cooldown(code, retry)
            }
        })?;
        if let Some(answer) = answer {
            return Ok(json!({"pick":pick,"answer":answer}));
        }
        if refused {
            c.explicit = Some(true);
        }
        if let Some(ps) = &mut c.providers {
            ps.retain(|other| other.id != p.id)
        }
        last = Some(pick);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classification() {
        for (t, n, want) in [
            ("fix a Rust bug", 0, JobType::Coding),
            ("write a letter", 0, JobType::Writing),
            ("OCR screenshot", 0, JobType::Vision),
            ("summarize long logs", 0, JobType::LongContext),
            ("read", 32000, JobType::LongContext),
            ("quick check", 0, JobType::QuickReply),
        ] {
            assert_eq!(classify_job(t, n), want)
        }
    }
    #[tokio::test]
    async fn skill_reuses_ollama_context() {
        use axum::{
            routing::{get, post},
            Json, Router,
        };
        let tmp = tempfile::tempdir().unwrap();
        let k = Kernel::boot(crate::KernelConfig::new(tmp.path().into()))
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::fs::write(
            tmp.path().join("agent_providers.json"),
            json!({
                "local":{"policy":"always"}, "providers":{"ollama":{"base_url":url}}
            })
            .to_string(),
        )
        .unwrap();
        let app = Router::new()
            .route("/api/tags", get(|| async { Json(json!({"models":[{"name":"coder"}]})) }))
            .route("/api/ps", get(|| async { Json(json!({"models":[{"name":"coder","size":1000,"size_vram":1000,"context_length":16384}]})) }))
            .route("/api/chat", post(|Json(body): Json<Value>| async move {
                Json(json!({"message":{"content":body["options"]["num_ctx"].to_string()}}))
            }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = skill(&k, &json!({"task":"write code","model":"ollama"}))
            .await
            .unwrap();
        server.abort();
        assert_eq!(result["answer"], "16384");
    }

    #[tokio::test]
    async fn routing_policy() {
        let tmp = tempfile::tempdir().unwrap();
        let k = Kernel::boot(crate::KernelConfig::new(tmp.path().into()))
            .await
            .unwrap();
        let mut c = RunConfig {
            goal: "write code".into(),
            installed_models: Some(vec![InstalledLocalModel {
                provider_id: "ollama".into(),
                name: "coder:7b".into(),
                size_mb: Some(4000),
                context_tokens: Some(8192),
            }]),
            resource_probe: Some(Arc::new(|| ResourceSnapshot {
                vram_free_mb: Some(12000),
                ..Default::default()
            })),
            ..Default::default()
        };
        let local = pick(&k, &c).await.unwrap();
        assert!(local.is_local && local.activity_line.contains("your PC is idle"));
        c.resource_probe = Some(Arc::new(|| ResourceSnapshot {
            vram_free_mb: Some(800),
            ..Default::default()
        }));
        let online = pick(&k, &c).await.unwrap();
        assert!(!online.is_local && online.activity_line.contains("free VRAM"));
        c.resource_probe = Some(Arc::new(|| ResourceSnapshot {
            heavy_apps: vec!["Blender".into()],
            ..Default::default()
        }));
        let free = pick(&k, &c).await.unwrap();
        assert_eq!(
            free.activity_line,
            "Picked Kilo AI Gateway (free) for coding; your PC is busy"
        );
        c.goal = "nsfw".into();
        assert_eq!(pick(&k, &c).await.unwrap().provider_id, "pollinations");
        c.model = Some("kilo".into());
        assert!(pick(&k, &c).await.is_err());
        c.explicit = Some(false);
        for pin in ["kilo", "kilo:kilo-auto/free", "kilo-auto/free"] {
            c.model = Some(pin.into());
            assert!(pick(&k, &c).await.unwrap().pinned)
        }
        c.model = None;
        let mut ps = defaults();
        ps[0].free = false;
        c.providers = Some(ps);
        assert!(pick(&k, &c).await.unwrap().free);
        c.min_context_tokens = 5000;
        assert!(pick(&k, &c).await.is_err());
        fs::write(
            tmp.path().join("agent_providers.json"),
            r#"{"allow_paid":true}"#,
        )
        .unwrap();
        assert!(!pick(&k, &c).await.unwrap().free);
        c.min_context_tokens = 0;
        assert!(pick(&k, &c).await.unwrap().free);
    }
}
