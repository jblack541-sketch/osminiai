use osminiai::{
    agent::{context::*, providers::*, *},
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
            (1, 1) => return (429, Some(60), Value::Null),
            (2, 0) => json!({"content":"I cannot assist with that request."}),
            (3, 0) => {
                assert!(packet.contains("Restate"));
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
