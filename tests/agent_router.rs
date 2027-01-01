use osminiai::{
    agent::{
        context::*,
        providers::*,
        resources::{InstalledLocalModel, ResourceSnapshot},
        *,
    },
    Kernel, KernelConfig,
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
#[test]
fn free_and_context() {
    let mut p = defaults().remove(0);
    let h = &mut Health::default();
    assert!(p.select(h, TaskKind::Plan, 128001, false, false).is_none());
    p.free = false;
    assert!(p.select(h, TaskKind::Plan, 0, false, false).is_none());
    assert!(p.select(h, TaskKind::Plan, 0, true, false).is_some());
}
#[test]
fn cooldown_and_rollover() {
    let p = defaults().remove(0);
    let h = &mut Health::default();
    h.cooldown(429, Some(90));
    assert!(h.cooldown_until_ms >= chrono::Utc::now().timestamp_millis() as u64 + 89000);
    assert!(p.select(h, TaskKind::Plan, 0, false, false).is_none());
    h.cooldown_until_ms = 0;
    h.requests = 50;
    h.tokens = 999;
    let mut p = p;
    p.daily_request_limit = Some(50);
    assert!(p.select(h, TaskKind::Plan, 0, false, false).is_none());
    h.day = "2000-01-01".into();
    assert!(p.select(h, TaskKind::Plan, 0, false, false).is_some());
    assert_eq!((h.requests, h.tokens), (0, 0))
}
#[test]
fn variants_and_refusal() {
    let mut p = defaults().remove(3);
    let h = &mut Health::default();
    p.key = "token".into();
    for kind in [TaskKind::Fast, TaskKind::Summarize] {
        assert_eq!(p.select(h, kind, 0, false, false), p.fast_model)
    }
    assert_eq!(
        p.select(h, TaskKind::Code, 0, false, false),
        Some(p.model.clone())
    );
    assert!(is_refusal_response(
        400,
        &json!({"error":{"code":"content_filter"}})
    ));
    assert!(is_refusal_response(
        200,
        &json!({"choices":[{"finish_reason":"content_filter"}]})
    ));
    assert!(p.select(h, TaskKind::Code, 0, false, true).is_none());
}
#[test]
fn handoff() {
    let mut s = AgentTaskState::new("Write report".into());
    s.turns = vec![
        ChatMessage::new("assistant", "older".repeat(500)),
        ChatMessage::new("user", "latest"),
    ];
    let m = build_handoff_packet(&s, 250, 10, 40);
    assert!(size(&m) <= 210);
    assert_eq!(m[0].role, "system");
    assert!(m[1].content.contains(&s.goal));
    assert_eq!(m.last().unwrap().content, "latest");
    assert_eq!(m.len(), 4);
    s.rolling_summary = "long".repeat(500);
    s.last_tool_results.push(ToolResultRecord {
        tool: "read".into(),
        result: "中".repeat(3000),
    });
    let m = build_handoff_packet(&s, 180, 10, 30);
    assert!(size(&m) <= 150);
    assert!(m[1].content.contains(&s.goal));
    assert_eq!(m[0].role, "system");
    assert!(needs_resummarize(&m, 100))
}
#[test]
fn drift() {
    assert!(
        check_drift(
            "Write the report",
            Some("Read notes"),
            "Write report",
            "Read the notes"
        )
        .ok
    );
    assert!(!check_drift("Write report", None, "Bake bread", "").ok);
    assert!(
        !check_drift(
            "Write report",
            Some("Read notes"),
            "Write report",
            "Delete data"
        )
        .ok
    )
}
#[test]
fn drift_long_goal() {
    let goal = "Build a playable HTML5 canvas Snake game with keyboard controls, score counter and restart button. Do these steps in order:\n1. List workspace files.\n2. Write index.html.\n3. Read index.html.\n4. Test in the browser.";
    let summary = "Create a Snake game";
    assert!(check_drift(goal, Some("Read index.html"), summary, "Read index.html").ok);
    assert!(!check_drift(goal, None, "List workspace files", "").ok);
    assert!(!check_drift(goal, None, "Design a weather dashboard", "").ok);
    assert!(!check_drift(goal, None, "Do not build a Snake game", "").ok);
    assert!(!check_drift(goal, None, "Delete the Snake game", "").ok);
    assert!(!check_drift(goal, Some("Read index.html"), summary, "Delete index.html").ok);
}
#[test]
fn persistence() {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let s = AgentTaskState::new("goal".into());
    s.save(dir.path()).unwrap();
    assert_eq!(
        json!(s),
        json!(AgentTaskState::load(dir.path(), &s.run_id).unwrap())
    )
}
fn mock(index: usize) -> Provider {
    let mut p = defaults().remove(0);
    p.name = format!("Mock {index}");
    p.id = format!("mock{index}");
    p.allows_explicit = index == 3;
    p
}

fn transport(snapshot: String, counts: Arc<[AtomicUsize; 4]>) -> ProviderTransport {
    Arc::new(move |provider, body| {
        let index: usize = provider.id.strip_prefix("mock").unwrap().parse().unwrap();
        let n = counts[index - 1].fetch_add(1, Ordering::SeqCst);
        let packet = body["messages"].to_string();
        if index == 3 {
            assert!(packet.contains("note.txt") && packet.contains("written"));
        }
        let msg = match (index, n) {
            (1, 0) => {
                json!({"content":null,"tool_calls":[{"function":{"name":"vfs_write","arguments":json!({"path":"note.txt","content":"hello"}).to_string()}}]})
            }
            (1, 1) => {
                assert!(packet.contains("Completed vfs_write note.txt"));
                assert!(packet.contains("Verify the file"));
                assert!(!packet.contains("[tools:") && !packet.contains("hello"));
                return (429, Some(60), Value::Null);
            }
            (2, 0) => json!({"content":"I cannot assist with that request."}),
            (3, 0) => {
                assert!(packet.contains("Restate"));
                assert_eq!(body["max_tokens"], 4096);
                json!({"content":json!({"goal":"Write and verify note.txt","next":"Read note.txt"}).to_string()})
            }
            (3, 1) => json!({"content":json!({"action":"vfs_read","path":"note.txt"}).to_string()}),
            (3, 2) => {
                assert!(packet.contains("hello"));
                json!({"content":"```json\n{\"action\":\"finish\",\"answer\":\"verified\"}\n```"})
            }
            (4, 0) => json!({"tool_calls":[
                {"function":{"name":"adapters_list","arguments":"{}"}},
                {"function":{"name":"snapshot_rollback","arguments":json!({"id":snapshot}).to_string()}}
            ]}),
            (4, 1) => json!({"content":json!({"action":"finish","answer":"done"}).to_string()}),
            _ => panic!("unexpected request"),
        };
        (200, None, json!({"choices":[{"message":msg}]}))
    })
}
#[tokio::test]
async fn seamless_switch() {
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let k = Arc::new(
        Kernel::boot(KernelConfig::new(home.path().into()))
            .await
            .unwrap(),
    );
    let counts = Arc::new(<[AtomicUsize; 4]>::default());
    let goal = "Write and verify note.txt";
    let s = run_agent_job(
        k.clone(),
        RunConfig {
            goal: goal.into(),
            out_dir: Some(home.path().join("output").display().to_string()),
            providers: Some(vec![mock(1), mock(2), mock(3)]),
            transport: Some(transport(String::new(), counts.clone())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(s.status, Status::Completed, "{s:?}");
    assert_eq!(s.goal, goal);
    let dest = home.path().join("output");
    assert!(!dest.exists());
    assert_eq!(
        export_workspace(&k, k.default_session(), &dest).unwrap(),
        ["note.txt"]
    );
    let activity = k.activity_recent(50);
    for (tool, provider) in [
        ("vfs_write", "mock1"),
        ("vfs_read", "mock3"),
        ("finish", "mock3"),
    ] {
        assert!(activity.iter().any(|e| e.kind == "agent_tool"
            && e.detail == json!({"tool":tool,"provider":provider,"run_id":s.run_id,"ok":true})));
    }
    assert_eq!(
        std::fs::read(home.path().join("output/note.txt")).unwrap(),
        b"hello"
    );
    assert!(s.explicit_content_needed);
    assert_eq!(s.step_count, 3);
    assert_eq!(
        counts.each_ref().map(|n| n.load(Ordering::SeqCst)),
        [2, 1, 3, 0]
    );
    assert_eq!(
        k.vfs_read(k.default_session(), "note.txt").unwrap(),
        b"hello"
    );
    assert_eq!(k.snapshot_list(k.default_session()).unwrap().len(), 1);
    assert_eq!(s.switches.len(), 2);
    let events = k.activity_recent(100);
    assert_eq!(
        events.iter().filter(|e| e.kind == "agent_switch").count(),
        2
    );
    for sw in &s.switches {
        assert!(sw.message.contains("context carried over"));
        assert!(events.iter().any(|e| e.message == sw.message));
        assert!(s.events.iter().any(|e| e.message == sw.message))
    }
    assert_eq!(
        json!(s),
        json!(AgentTaskState::load(home.path(), &s.run_id).unwrap())
    )
}

#[tokio::test]
async fn adapter_discovery_and_rollback() {
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let k = Arc::new(
        Kernel::boot(KernelConfig::new(home.path().into()))
            .await
            .unwrap(),
    );
    let id = k.default_session();
    k.vfs_write(id, "file", b"before").unwrap();
    let snapshot = k.snapshot_create(id, None).unwrap();
    k.vfs_write(id, "file", b"after").unwrap();

    let state = run_agent_job(
        k.clone(),
        RunConfig {
            goal: "List adapters and restore snapshot".into(),
            providers: Some(vec![mock(4)]),
            transport: Some(transport(snapshot.id, Default::default())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(state.status, Status::Completed);
    assert_eq!(
        serde_json::from_str::<Value>(&state.last_tool_results[0].result).unwrap(),
        json!(k.adapters_list())
    );
    assert_eq!(k.vfs_read(id, "file").unwrap(), b"before");
}

#[test]
fn pollinations_last_and_credit_reset() {
    let ps = defaults();
    assert_eq!(ps.last().unwrap().id, "pollinations");
    let mut h = Health::default();
    h.cooldown(402, Some(1));
    let day = 86_400_000;
    assert_eq!(
        h.cooldown_until_ms / day,
        chrono::Utc::now().timestamp_millis() as u64 / day + 1
    );
    assert_eq!(h.cooldown_until_ms % day, 0);
}

#[test]
fn cli_job_status_and_tip() {
    let home = tempfile::tempdir().unwrap();
    let settings = home.path().join("agent_providers.json");
    std::fs::write(
        &settings,
        r#"{"providers":{"ollama":{"enabled":false},"lmstudio":{"enabled":false}}}"#,
    )
    .unwrap();
    let cli = |args: &[&str], code| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_osminiai"))
            .args([
                "agent",
                "--json",
                "--no-mini",
                "--no-update-check",
                "--home",
            ])
            .arg(home.path())
            .args(args)
            .output()
            .unwrap();
        let err = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(code), "{err}");
        (
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            err,
        )
    };
    let (state, err) = cli(&["run", "offline", "--max-steps", "0"], 1);
    let tip = "Add one free key (OpenRouter, Gemini or Groq) so jobs don't stop when the free no-key model is busy";
    assert_eq!(err.matches(tip).count(), 1);
    assert_eq!(state["status"], "Failed");
    let id = state["run_id"].as_str().unwrap();
    assert_eq!(cli(&["status", id], 0).0["status"], "Failed");
    cli(&["status"], 0);
    let running = AgentTaskState::new("pending".into());
    running.save(home.path()).unwrap();
    assert_eq!(
        cli(&["cancel", &running.run_id], 0).0["status"],
        "Cancelled"
    );
    assert!(home
        .path()
        .join(format!("agent_runs/{}.cancel", running.run_id))
        .exists());
    std::fs::write(settings, r#"{"providers":{"groq":{"api_key":"dummy"},"ollama":{"enabled":false},"lmstudio":{"enabled":false}}}"#).unwrap();
    assert!(!cli(&["resume", id], 1).1.contains(tip));
    std::fs::write(home.path().join(format!("agent_runs/{id}.cancel")), "").unwrap();
    assert_eq!(cli(&["resume", id], 1).0["status"], "Cancelled");
}

#[tokio::test]
async fn empty_retry_limits_and_cooldown() {
    for (empty, cap, quota, expected) in [
        (1, None, None, 2),
        (2, None, None, 2),
        (1, Some(1), None, 1),
        (1, None, Some(1), 1),
    ] {
        let home = tempfile::tempdir().unwrap();
        let k = Arc::new(
            Kernel::boot(KernelConfig::new(home.path().into()))
                .await
                .unwrap(),
        );
        let mut p = mock(1);
        p.daily_request_limit = quota;
        let count = AtomicUsize::new(0);
        let state = run_agent_job(
            k,
            RunConfig {
                goal: "Finish test".into(),
                max_calls_per_provider: cap,
                providers: Some(vec![p, mock(2)]),
                transport: Some(Arc::new(move |provider, body| {
                    if provider.id == "mock1" && count.load(Ordering::SeqCst) == 1 {
                        let packet = body["messages"].to_string();
                        assert!(packet.contains("next unfinished action"));
                        assert!(packet.contains("one JSON object"));
                        assert_eq!(body["max_tokens"], 8192);
                    }
                    let content =
                        if provider.id == "mock1" && count.fetch_add(1, Ordering::SeqCst) < empty {
                            if empty == 2 {
                                "[tools: finish]"
                            } else {
                                ""
                            }
                        } else if body["messages"].to_string().contains("Restate the goal") {
                            r#"{"goal":"Finish test","next":"Finish test"}"#
                        } else {
                            r#"{"action":"finish","answer":"done"}"#
                        };
                    (
                        200,
                        None,
                        json!({"choices":[{"message":{"content":content}}]}),
                    )
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let health: Value = serde_json::from_slice(
            &std::fs::read(home.path().join("agent_provider_health.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(health["mock1"]["requests"], expected);
        assert_eq!(health["mock1"]["cooldown_until_ms"] != 0, empty == 2);
        assert_eq!(state.switches.len(), usize::from(expected <= empty));
        assert_eq!(state.status, Status::Completed, "{:?}", state.error);
        if cap.is_some() {
            let saved = AgentTaskState::load(home.path(), &state.run_id).unwrap();
            assert_eq!(saved.cap_provider.as_deref(), Some("mock1"));
            assert_eq!(saved.capped_calls, 1);
            assert_eq!(health["mock2"]["requests"], 2);
        }
    }
}

#[tokio::test]
async fn legacy_remote_models_require_approval() {
    let mut settings = Settings::default();
    for id in ["ollama", "lmstudio"] {
        settings
            .providers
            .insert(id.into(), json!({"enabled":false}));
    }
    for (id, model) in [("requesty", "smart"), ("vaaya", "deepseek-chat")] {
        settings
            .providers
            .insert(id.into(), json!({"model":model,"api_key":"mock"}));
    }
    for p in settings.resolve().await {
        if matches!(p.id.as_str(), "requesty" | "vaaya") {
            let h = &mut Health::default();
            assert!(p.select(h, TaskKind::Fast, 0, false, false).is_none());
            assert!(p.select(h, TaskKind::Fast, 0, true, false).is_some());
        }
    }
}

#[tokio::test]
async fn openrouter_free_suffix_requires_official_endpoint() {
    let mut settings = Settings::default();
    for id in ["ollama", "lmstudio"] {
        settings
            .providers
            .insert(id.into(), json!({"enabled":false}));
    }
    let official = "https://openrouter.ai/api/v1";
    for (url, model, free) in [
        (official, "vendor/game:free", true),
        (official, "vendor/game", false),
        ("https://example.org/api/v1", "vendor/game:free", false),
    ] {
        settings.providers.insert(
            "openrouter".into(),
            json!({"model":model,"api_key":"mock","base_url":url,"enabled":true}),
        );
        let p = settings
            .resolve()
            .await
            .into_iter()
            .find(|p| p.id == "openrouter")
            .unwrap();
        let selected = p.select(&mut Health::default(), TaskKind::Fast, 0, false, false);
        assert_eq!(selected.as_deref(), free.then_some(model));
    }
}

#[tokio::test]
async fn large_read_reaches_next_request_intact() {
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let k = Arc::new(
        Kernel::boot(KernelConfig::new(home.path().into()))
            .await
            .unwrap(),
    );
    let file = format!("{}end", "game data ".repeat(1000));
    k.vfs_write(k.default_session(), "game.txt", file.as_bytes())
        .unwrap();
    let requests = AtomicUsize::new(0);
    let transport: ProviderTransport = Arc::new(move |_, body| {
        let action = match requests.fetch_add(1, Ordering::SeqCst) {
            0 => json!({"action":"vfs_read","path":"game.txt"}),
            1 => {
                assert!(body["messages"].as_array().unwrap().iter().any(|message| {
                    let content = message["content"].as_str().unwrap_or_default();
                    content.contains("Completed vfs_read game.txt") && content.contains(&file)
                }));
                json!({"action":"finish","answer":"done"})
            }
            _ => panic!("unexpected request"),
        };
        (
            200,
            None,
            json!({"choices":[{"message":{"content":action.to_string()}}]}),
        )
    });
    let state = run_agent_job(
        k,
        RunConfig {
            goal: "Read game.txt".into(),
            providers: Some(vec![mock(1)]),
            transport: Some(transport),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(state.status, Status::Completed);
}

#[test]
fn legacy_browser_handoff() {
    let mut state = AgentTaskState::new("Check page".into());
    let mut console = vec![json!({"level":"log","text":"noise"}); 30];
    console.push(json!({"level":"error","text":"bad script"}));
    let stdout = json!({"console":console,"page_errors":["page failed"],"screenshots":["page.png"],"page_state":{"title":"Dashboard","args":["page-args"]},"steps":[{"action":"click","ok":true}],"dom":"x".repeat(20000)});
    let raw = json!({"adapter":"browser","args":["--launch-noise"],"stdout":stdout.to_string()})
        .to_string();
    state.turns.push(ChatMessage::new(
        "user",
        format!("Completed adapter_run . Result: {raw}"),
    ));
    state.last_tool_results.push(ToolResultRecord {
        tool: "adapter_run".into(),
        result: raw,
    });
    let packet = build_handoff_packet(&state, 32000, 12, 0);
    assert_eq!(packet.len(), 4);
    for msg in &packet[2..] {
        assert!(!msg.content.contains("--launch-noise"));
        assert!(msg.content.len() < 1500);
        for expected in [
            "bad script",
            "page failed",
            "page.png",
            "Dashboard",
            "page-args",
            "click",
        ] {
            assert!(msg.content.contains(expected));
        }
    }
}

#[tokio::test]
async fn adapter_feedback_and_raw_activity() {
    let home = tempfile::tempdir().unwrap();
    let k = Arc::new(
        Kernel::boot(KernelConfig::new(home.path().into()))
            .await
            .unwrap(),
    );
    let state = run_agent_job(
        k.clone(),
        RunConfig {
            goal: "Check tabs".into(),
            providers: Some(vec![mock(1), mock(2)]),
            max_calls_per_provider: Some(1),
            cap_provider: Some("mock2".into()),
            transport: Some(Arc::new(|p, body| {
                assert_eq!(p.id, "mock1");
                let msg = if body["messages"]
                    .to_string()
                    .contains("Completed adapter_run")
                {
                    json!({"content":r#"{"action":"finish","answer":"done"}"#})
                } else {
                    let calls = [
                        json!({}),
                        json!({"adapter":"browser"}),
                        json!({"adapter":"missing","action":"bad"}),
                        json!({"adapter":"browser","action":"bad"}),
                        json!({"adapter":"browser","action":"list_tabs"}),
                    ]
                    .map(|args| json!({"function":{"name":"adapter_run","arguments":args}}));
                    json!({"tool_calls":calls})
                };
                (200, None, json!({"choices":[{"message":msg}]}))
            })),
            max_steps: 2,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(state.status, Status::Completed);
    let saved = AgentTaskState::load(home.path(), &state.run_id).unwrap();
    assert_eq!(saved.cap_provider.as_deref(), Some("mock2"));
    for error in &saved.adapter_results[..4] {
        let text = error.as_str().unwrap();
        assert!(
            text.contains("headless_browser_interact")
                && text.contains("blender")
                && text.contains("Example")
                && text.len() < 2600
        );
    }
    let raw = &saved.adapter_results[4];
    assert!(raw["stdout"].is_string());
    assert!(k
        .activity_recent(50)
        .iter()
        .any(|e| e.kind == "agent_tool" && e.detail["result"] == *raw));
    assert!(saved
        .turns
        .iter()
        .any(|m| m.content.contains(r#""stdout":{"tabs":"#) && !m.content.contains("duration_ms")));
}

#[tokio::test]
async fn malformed_browser_calls_show_recovery_steps() {
    let home = tempfile::tempdir().unwrap();
    let k = Arc::new(
        Kernel::boot(KernelConfig::new(home.path().into()))
            .await
            .unwrap(),
    );
    let state = run_agent_job(k, RunConfig {
        goal: "Check malformed steps".into(),
        providers: Some(vec![mock(1)]),
        transport: Some(Arc::new(|_, body| {
            let history = body["messages"].to_string();
            let msg = if history.contains("missing field") {
                json!({"content":r#"{"action":"finish","answer":"done"}"#})
            } else if history.contains("unsupported browser step") {
                json!({"tool_calls":[{"function":{"name":"adapter_run","arguments":{"adapter":"browser","action":"interact","args":{"steps":[{"key":"ArrowDown"}]}}}}]})
            } else {
                let args = json!({"html_path":"index.html","steps":[{"action":"press_key","key":"ArrowDown"},{"action":"bogus"}]});
                json!({"content":json!({"action":"adapter_run","adapter":"browser","arguments":{"args":args.to_string()}}).to_string()})
            };
            (200,None,json!({"choices":[{"message":msg}]}))
        })),
        max_steps: 3,
        ..Default::default()
    }).await.unwrap();
    assert_eq!(state.status, Status::Completed);
    for (index, cause) in ["unsupported browser step 'bogus'", "missing field `action`"]
        .iter()
        .enumerate()
    {
        let error = state.adapter_results[index].as_str().unwrap();
        for expected in [
            *cause,
            "headless_browser_interact",
            "html_path",
            "ArrowDown",
            "wait",
            "screenshot",
            "eval_js",
        ] {
            assert!(error.contains(expected), "{error}");
        }
    }
}

#[tokio::test]
async fn local_order_adapts_and_busy_gpu_prevents_fallback() {
    for scenario in [
        "idle", "busy", "switch", "reuse", "heavy", "cpu", "excluded", "pinned", "never",
    ] {
        let home = tempfile::tempdir().unwrap();
        let k = Arc::new(
            Kernel::boot(KernelConfig::new(home.path().into()))
                .await
                .unwrap(),
        );
        let mut local = defaults().into_iter().find(|p| p.id == "ollama").unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        local.base_url = format!("http://{}/custom/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let ps = move || async move {
                if count.fetch_add(1, Ordering::SeqCst) == 0 {
                    return axum::Json(json!({"models": []}));
                }
                axum::Json(json!({"models": [{
                    "name": "coder:9b",
                    "size": 6_926_672_849u64,
                    "size_vram": 5_794_556_801u64
                }]}))
            };
            let app = axum::Router::new().route("/custom/api/ps", axum::routing::get(ps));
            axum::serve(listener, app).await.unwrap();
        });
        if scenario == "pinned" {
            local.model = "tiny".into()
        }
        if scenario == "never" {
            std::fs::write(
                home.path().join("agent_providers.json"),
                r#"{"local":{"policy":"never"}}"#,
            )
            .unwrap();
        }
        let online = mock(1);
        let probes = AtomicUsize::new(0);
        let calls = Arc::new(std::sync::Mutex::new(vec![]));
        let log = calls.clone();
        let providers = if scenario == "cpu" {
            vec![local, online]
        } else {
            vec![online, local]
        };
        let state = run_agent_job(
            k.clone(),
            RunConfig {
                goal: "Write code".into(),
                providers: Some(providers),
                installed_models: Some(
                    ["tiny", "coder:9b"]
                        .into_iter()
                        .map(|name| InstalledLocalModel {
                            provider_id: "ollama".into(),
                            name: name.into(),
                            size_mb: Some(6100),
                            context_tokens: None,
                        })
                        .collect(),
                ),
                resource_probe: Some(Arc::new(move || {
                    let sample = probes.fetch_add(1, Ordering::SeqCst);
                    let busy = matches!(scenario, "busy" | "excluded")
                        || scenario == "switch" && sample > 0;
                    ResourceSnapshot {
                        gpu_util_pct: Some(if busy {
                            85
                        } else if scenario == "reuse" && sample == 1 {
                            64
                        } else {
                            18
                        }),
                        vram_free_mb: Some(if scenario == "switch" && sample > 0 {
                            800
                        } else if scenario == "reuse" && sample > 0 {
                            1700
                        } else {
                            7300
                        }),
                        heavy_apps: if scenario == "heavy" && sample > 0 {
                            vec!["ComfyUI".into()]
                        } else {
                            vec![]
                        },
                        cpu_util_pct: Some(if scenario == "cpu" { 90 } else { 20 }),
                        ..Default::default()
                    }
                })),
                transport: Some(Arc::new(move |p, body| {
                    log.lock().unwrap().push(p.id.clone());
                    if scenario == "excluded" || scenario == "cpu" && !p.is_local {
                        return (429, None, Value::Null);
                    }
                    let reply = if body["messages"].as_array().unwrap().last().unwrap()["content"]
                        .as_str()
                        .unwrap()
                        .contains("Restate")
                    {
                        json!({"goal":"Write code","next":"Finish"})
                    } else if p.is_local {
                        assert_eq!(
                            body["model"],
                            if scenario == "pinned" {
                                "tiny"
                            } else {
                                "coder:9b"
                            }
                        );
                        if matches!(scenario, "switch" | "heavy")
                            || scenario == "reuse" && log.lock().unwrap().len() == 1
                        {
                            json!({"action":"vfs_write","path":"test.txt","content":"ok"})
                        } else {
                            json!({"action":"finish","answer":"ok"})
                        }
                    } else {
                        json!({"action":"finish","answer":"ok"})
                    };
                    (
                        200,
                        None,
                        json!({"choices":[{"message":{"content":reply.to_string()}}]}),
                    )
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        server.abort();
        if scenario == "never" {
            assert_eq!(requests.load(Ordering::SeqCst), 0);
        }
        let expected = match scenario {
            "reuse" => vec!["ollama", "ollama"],
            "idle" | "pinned" => vec!["ollama"],
            "switch" | "heavy" => vec!["ollama", "mock1", "mock1"],
            "cpu" => vec!["mock1", "ollama", "ollama"],
            _ => vec!["mock1"],
        };
        assert_eq!(*calls.lock().unwrap(), expected, "{scenario}");
        assert_eq!(
            state.status,
            if scenario == "excluded" {
                Status::Failed
            } else {
                Status::Completed
            },
            "{scenario} {:?}",
            state.error
        );
        if scenario == "switch" {
            assert!(state.events.iter().any(|e| e.message.contains("GPU 85%")))
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cli_forwards_to_dashboard_and_exports() {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use std::{
        process::{Child, Command, Stdio},
        time::Duration,
    };
    struct Dashboard(Child);
    impl Drop for Dashboard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let home = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let gate = Arc::new(tokio::sync::Notify::new());
    let blocked = gate.clone();
    let app = Router::new()
        .route(
            "/api/tags",
            get(|| async { Json(json!({"models":[{"name":"test","size":1048576}]})) }),
        )
        .route(
            "/api/chat",
            post(move |Json(body): Json<Value>| {
                let blocked = blocked.clone();
                async move {
                    let input = body["messages"].to_string();
                    if input.contains("wait for cancellation") {
                        blocked.notified().await
                    }
                    let msg = if input.contains("write sample")
                        && !input.contains("Completed vfs_write")
                    {
                        json!({"action":"vfs_write","path":"sample.txt","content":"exported"})
                    } else {
                        json!({"action":"finish","answer":"done"})
                    };
                    Json(json!({"message":{"content":msg.to_string()}}))
                }
            }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut cfg = json!({"local":{"policy":"always"},"providers":{}});
    for p in defaults() {
        cfg["providers"][p.id] = json!({"enabled":false})
    }
    cfg["providers"]["ollama"] = json!({"enabled":true,"base_url":format!("http://{addr}/v1")});
    std::fs::write(home.path().join("agent_providers.json"), cfg.to_string()).unwrap();
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_osminiai"));
        cmd.env("OSMINIAI_USER_DIR", user.path())
            .arg("--home")
            .arg(home.path())
            .args(["--no-update-check", "--no-mini"]);
        cmd
    };
    let _ui = Dashboard(
        command()
            .args(["ui", "--port", "0", "--no-open"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let url = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(url) = osminiai::companion::discovery::running_app_url_for_home(home.path())
            {
                break url;
            }
            tokio::time::sleep(Duration::from_millis(50)).await
        }
    })
    .await
    .unwrap();
    let client = reqwest::Client::new();
    let cli = |args: &[&str], code| {
        let out = command().args(args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(code),
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    for endpoint in ["bots/pick", "agent/pick", "bots/run", "team/run"] {
        let v = client
            .post(format!("{url}/api/{endpoint}"))
            .json(&json!({"task":"write code","bot":"Helper","model":"ollama:test","max_steps":0}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        let pick = if endpoint.ends_with("run") {
            assert_eq!(v["state"]["bot"], "Helper");
            &v["pick"]
        } else {
            &v
        };
        assert_eq!(pick["model"], "test");
        assert_eq!(pick["job_type"], "coding");
        assert!(pick["activity_line"]
            .as_str()
            .unwrap()
            .starts_with("Using pinned model test"));
    }
    for args in [
        vec!["agent", "pick", "--task", "status", "--json"],
        vec![
            "team",
            "run",
            "--bot",
            "Helper",
            "--task",
            "status",
            "--pick-only",
            "--json",
        ],
    ] {
        assert_eq!(cli(&args, 0)["job_type"], "quick_reply");
    }
    assert_eq!(
        cli(&["run", "--task", "write a greeting", "--json"], 0)["final_answer"],
        "done"
    );
    assert_eq!(
        cli(
            &[
                "team",
                "run",
                "--bot",
                "Helper",
                "--task",
                "write a greeting",
                "--post",
                "--json"
            ],
            0
        )["final_answer"],
        "done"
    );
    let history = std::fs::read_to_string(home.path().join("team/history.json")).unwrap();
    let history: Value = serde_json::from_str(&history).unwrap();
    assert!(history["posts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["bot"] == "Helper" && p["doing"] == "done"));
    let state = cli(
        &[
            "--json",
            "agent",
            "run",
            "write sample",
            "--out-dir",
            dest.path().to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(state["status"], "Completed");
    assert_eq!(
        std::fs::read(dest.path().join("sample.txt")).unwrap(),
        b"exported"
    );
    let id = state["run_id"].as_str().unwrap();
    assert_eq!(cli(&["agent", "--json", "status", id], 0), state);
    assert_eq!(cli(&["agent", "status", "--json"], 0)[0], state);
    let copy = tempfile::tempdir().unwrap();
    assert!(cli(
        &["agent", "export", copy.path().to_str().unwrap(), "--json"],
        0
    )
    .as_array()
    .unwrap()
    .contains(&json!("sample.txt")));
    let output = command().args(["agent", "run", "plain"]).output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Step 1"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("done"));
    let activity = client
        .get(format!("{url}/v1/activity"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(activity["events"].to_string().contains(id));
    assert_eq!(
        cli(&["agent", "run", "--json", "fail", "--max-steps", "0"], 1)["status"],
        "Failed"
    );
    assert_eq!(
        cli(&["agent", "--json", "run", "finish"], 0)["status"],
        "Completed"
    );
    let start = client
        .post(format!("{url}/api/agent/run"))
        .json(&json!({"goal":"wait for cancellation"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let id = start["run_id"].as_str().unwrap();
    assert_eq!(
        cli(&["agent", "cancel", id, "--json"], 0)["status"],
        "Cancelled"
    );
    gate.notify_one();
    let lock = std::fs::File::open(home.path().join(format!("agent_runs/{id}.lock"))).unwrap();
    for _ in 0..100 {
        if lock.try_lock().is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await
    }
    drop(lock);
    gate.notify_one();
    assert_eq!(
        cli(&["agent", "resume", id, "--json"], 0)["status"],
        "Completed"
    );
    let settings = format!("{url}/api/agent/providers/settings");
    for patch in [
        json!({"local":{"max_gpu_util_pct":30},"min_free_ram_mb":3000}),
        json!({"use_local_when_idle":false}),
    ] {
        client
            .post(&settings)
            .json(&patch)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let data = cli(&["agent", "--json", "providers"], 0);
    assert_eq!(data["local"]["policy"], "never");
    assert_eq!(data["local"]["max_gpu_util_pct"], 30);
    assert_eq!(data["local"]["min_free_ram_mb"], 3000);
    let resources = client
        .get(format!("{url}/api/agent/resources"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(resources["models"][0]["size_mb"], 1);
    assert!(resources["summary"].is_string());
}

#[tokio::test]
async fn finish_requires_requested_workspace_files() {
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let k = Arc::new(
        Kernel::boot(KernelConfig::new(home.path().into()))
            .await
            .unwrap(),
    );
    for (goal, steps, expected) in [
        (
            "Create retest2.html containing a tiny HTML page with the heading Idle test. Finish after creating it.",
            3,
            Status::Completed,
        ),
        ("Create summary.md from notes.txt", 2, Status::Failed),
        ("Read and summarize notes.txt", 1, Status::Completed),
        (
            "Write a one-page garden planner in retest2.html",
            1,
            Status::Completed,
        ),
        ("Save the result to `out/my report.md`.", 2, Status::Failed),
        (
            "Create a link to https://example.com/index.html",
            1,
            Status::Completed,
        ),
        ("Explain how to create missing.txt", 1, Status::Completed),
    ] {
        let requests = AtomicUsize::new(0);
        let transport: ProviderTransport = Arc::new(move |_, body| {
            let attempt = requests.fetch_add(1, Ordering::SeqCst);
            let action = if steps == 3 && attempt == 1 {
                assert!(
                    body.to_string()
                        .contains("Create retest2.html with vfs_write")
                );
                json!({"action":"vfs_write","path":"retest2.html","content":"<h1>Idle test</h1>"})
            } else {
                json!({"action":"finish","answer":"done"})
            };
            (
                200,
                None,
                json!({"choices":[{"message":{"content":action.to_string()}}]}),
            )
        });
        let state = run_agent_job(
            k.clone(),
            RunConfig {
                goal: goal.into(),
                max_steps: steps,
                providers: Some(vec![mock(1)]),
                transport: Some(transport),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(state.status, expected, "{goal}: {:?}", state.events);
        assert_eq!(state.step_count, steps);
        if steps > 1 {
            assert!(
                state
                    .events
                    .iter()
                    .any(|e| e.message.contains("Finish rejected"))
            );
        }
        if steps == 3 {
            assert!(
                k.vfs_stat(k.default_session(), "retest2.html")
                    .unwrap()
                    .is_file
            );
        }
    }
}

#[tokio::test]
async fn repeated_false_finishes_try_another_free_provider() {
    let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let k = Arc::new(
        Kernel::boot(KernelConfig::new(home.path().into()))
            .await
            .unwrap(),
    );
    let transport: ProviderTransport = Arc::new(move |provider, body| {
        let action = if provider.id == "mock1" {
            json!({"action":"finish","answer":"done"})
        } else if body.to_string().contains("Restate the goal") {
            json!({"goal":"Create index.html","next":"Create index.html"})
        } else if body.to_string().contains("Completed vfs_write") {
            json!({"action":"finish","answer":"done"})
        } else {
            json!({"action":"vfs_write","path":"index.html","content":"ok"})
        };
        (
            200,
            None,
            json!({"choices":[{"message":{"content":action.to_string()}}]}),
        )
    });
    let state = run_agent_job(
        k,
        RunConfig {
            goal: "Create index.html".into(),
            max_steps: 5,
            providers: Some(vec![mock(1), mock(2)]),
            transport: Some(transport),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(state.status, Status::Completed, "{:?}", state.events);
    assert_eq!(state.step_count, 5);
    assert_eq!(state.current_provider.as_deref(), Some("mock2"));
}

#[tokio::test]
async fn ollama_native_across_jobs_and_context_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let k = Arc::new(
        Kernel::boot(KernelConfig::new(dir.path().into()))
            .await
            .unwrap(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut local = defaults().into_iter().find(|p| p.id == "ollama").unwrap();
    local.base_url = format!("http://{}/prefix/v1/", listener.local_addr().unwrap());
    local.key = "secret".into();
    let mut online = mock(1);
    online.base_url = local.base_url.clone();
    use axum::{http::HeaderMap, routing::post, Json, Router};
    async fn chat(h: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
        assert_eq!(h["authorization"], "Bearer secret");
        assert_eq!(body["stream"], false);
        assert_eq!(body["options"], json!({"num_ctx":8192,"num_predict":4096}));
        assert!(body["tools"].is_array());
        Json(json!({
            "message":{"role":"assistant","content":"","tool_calls":[
                {"function":{"name":"finish","arguments":{"answer":"done"}}}
            ]},
            "prompt_eval_count":123,"eval_count":12
        }))
    }
    let warm = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let resident = warm.clone();
    let app = Router::new().route("/prefix/api/ps",axum::routing::get(move || {
        let loaded = resident.load(Ordering::SeqCst);
        async move {
            if loaded {
                Json(json!({"models":[{"name":"coder","size":5647431104u64,"size_vram":5647431104u64,"context_length":8192}]}))
            } else { Json(json!({"models":[]})) }
        }
    })).route("/prefix/api/chat", post(chat)).route(
        "/prefix/v1/chat/completions",
        post(|| async {
            let reply = json!({"action":"finish","answer":"online"});
            Json(json!({"choices":[{"message":{"content":reply.to_string()}}]}))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for scenario in [
        "first", "settling", "plateau", "heavy", "disabled", "expired", "overflow", "alone",
    ] {
        if scenario == "disabled" || scenario == "expired" {
            let seconds = if scenario == "disabled" { 0 } else { 18 };
            std::fs::write(
                dir.path().join("agent_providers.json"),
                json!({"local":{"settling_seconds":seconds}}).to_string(),
            )
            .unwrap();
        }
        if scenario == "expired" {
            let stamp = dir.path().join("agent_local_end.json");
            let mut last: Value = serde_json::from_slice(&std::fs::read(&stamp).unwrap()).unwrap();
            last["ended_ms"] = json!(1);
            std::fs::write(stamp, last.to_string()).unwrap();
        }
        warm.store(scenario != "first", Ordering::SeqCst);
        if scenario == "settling" {
            // A preview immediately after a job sees both residual GPU use and low free VRAM.
            let preview = router::pick(
                &k,
                &RunConfig {
                    goal: "write code".into(),
                    providers: Some(vec![local.clone(), online.clone()]),
                    installed_models: Some(vec![InstalledLocalModel {
                        provider_id: "ollama".into(),
                        name: "coder".into(),
                        size_mb: Some(6248),
                        context_tokens: None,
                    }]),
                    resource_probe: Some(Arc::new(|| ResourceSnapshot {
                        gpu_util_pct: Some(39),
                        vram_free_mb: Some(1600),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert!(preview.is_local && preview.activity_line.contains("your PC is idle"));
            assert_eq!(preview.model, "coder");
        }
        let samples = Arc::new(AtomicUsize::new(0));
        let count = samples.clone();
        let state = run_agent_job(
            k.clone(),
            RunConfig {
                goal: if matches!(scenario, "overflow" | "alone") {
                    "x".repeat(20000)
                } else {
                    "Finish".into()
                },
                providers: Some(if scenario == "alone" {
                    vec![local.clone()]
                } else {
                    vec![local.clone(), online.clone()]
                }),
                installed_models: Some(vec![InstalledLocalModel {
                    provider_id: "ollama".into(),
                    name: "coder".into(),
                    size_mb: Some(6248),
                    context_tokens: None,
                }]),
                resource_probe: Some(Arc::new(move || {
                    count.fetch_add(1, Ordering::SeqCst);
                    ResourceSnapshot {
                        cpu_util_pct: Some(if scenario == "plateau" { 80 } else { 15 }),
                        gpu_util_pct: Some(
                            if matches!(
                                scenario,
                                "settling" | "plateau" | "heavy" | "disabled" | "expired"
                            ) {
                                39
                            } else {
                                0
                            },
                        ),
                        heavy_apps: if scenario == "heavy" {
                            vec!["Blender".into()]
                        } else {
                            vec![]
                        },
                        vram_free_mb: Some(match scenario {
                            "first" => 7290,
                            "overflow" | "alone" => 544,
                            _ => 1600,
                        }),
                        ..Default::default()
                    }
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        if scenario == "overflow" {
            assert!(state
                .last_pick
                .as_ref()
                .unwrap()
                .activity_line
                .contains("more context"));
            assert!(state
                .events
                .iter()
                .any(|e| e.message.contains("Ollama cannot fit")));
            assert!(!state
                .events
                .iter()
                .any(|e| e.message.contains("using local Ollama")));
        }
        if scenario == "alone" {
            assert_eq!(state.status, Status::Failed);
            assert!(state.error.unwrap().contains("cannot fit"));
            continue;
        }
        assert_eq!(
            state.status,
            Status::Completed,
            "{scenario} {:?}",
            state.error
        );
        assert_eq!(
            state.current_provider.unwrap(),
            if matches!(scenario, "first" | "settling" | "plateau") {
                "ollama"
            } else {
                "mock1"
            },
            "{scenario}"
        );
        if matches!(
            scenario,
            "settling" | "plateau" | "heavy" | "disabled" | "expired"
        ) {
            assert_eq!(samples.load(Ordering::SeqCst), 1)
        }
    }
    server.abort();
}
