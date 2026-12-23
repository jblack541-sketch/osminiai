use osminiai::adapters::page_map::{format_compact, parse_page_map_value};
use osminiai::adapters::visual::{blank_frame_check, paint_rect_png, solid_png, varied_png, visual_diff};
use osminiai::approvals::{ApprovalDecision, ApprovalGate};
use osminiai::config::KernelConfig;
use osminiai::local_ai::{LocalAiClient, LocalAiConfig};
use osminiai::recorder::SessionRecorder;
use osminiai::server::router;
use osminiai::Kernel;
use serde_json::{json, Value};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn boot() -> (tempfile::TempDir, Kernel) {
    let dir = tempdir().unwrap();
    let mut cfg = KernelConfig::new(dir.path().to_path_buf());
    cfg.memory_only = true;
    cfg.workers = 2;
    let kernel = Kernel::boot(cfg).await.unwrap();
    (dir, kernel)
}

async fn spawn_server(kernel: Kernel) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(kernel);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[test]
fn page_map_parsing_and_compact_format() {
    let raw = json!([
        {"ref": 1, "role": "button", "name": "Sign in"},
        {"ref": 2, "role": "textbox", "name": "Search"},
        {"ref": 3, "role": "link", "name": "Download"}
    ]);
    let elements = parse_page_map_value(&raw).unwrap();
    assert_eq!(
        format_compact(&elements),
        "[1] button \"Sign in\"\n[2] textbox \"Search\"\n[3] link \"Download\""
    );
    let steps = osminiai::adapters::cdp::parse_steps(&json!({
        "steps": [
            {"action": "page_map"},
            {"action": "click_ref", "ref": 1},
            {"action": "type_ref", "type_ref": {"ref": 2, "text": "hello"}}
        ]
    }))
    .unwrap();
    assert_eq!(steps.len(), 3);
}

#[test]
fn visual_diff_and_blank_frames() {
    let black = blank_frame_check(&solid_png(20, 10, [0, 0, 0, 255]).unwrap()).unwrap();
    assert!(black.is_blank);
    let white = blank_frame_check(&solid_png(20, 10, [255, 255, 255, 255]).unwrap()).unwrap();
    assert!(white.is_blank);
    let varied = varied_png(32, 24).unwrap();
    assert!(!blank_frame_check(&varied).unwrap().is_blank);

    let same = visual_diff(&varied, &varied, false).unwrap();
    assert!(same.identical);
    let changed_png = paint_rect_png(&varied, 3, 4, 6, 5, [10, 200, 10, 255]).unwrap();
    let changed = visual_diff(&varied, &changed_png, false).unwrap();
    let bbox = changed.changed_box.unwrap();
    assert_eq!((bbox.x, bbox.y, bbox.width, bbox.height), (3, 4, 6, 5));
    let mismatch = visual_diff(&varied, &solid_png(8, 8, [1, 2, 3, 255]).unwrap(), false).unwrap();
    assert!(!mismatch.dimensions_match);
}

#[test]
fn recorder_exports_valid_skill_json() {
    let dir = tempdir().unwrap();
    let recorder = SessionRecorder::open(dir.path().to_path_buf());
    recorder.start();
    recorder.record("vfs_write", json!({"path": "a.txt", "content": "one"}));
    recorder.record(
        "headless_browser_page_map",
        json!({"url": "https://example.com"}),
    );
    recorder.stop();
    let path = dir.path().join("skills").join("recorded-demo.json");
    let skill = recorder
        .export_to_path("recorded-demo", &path, Some("Recorded demo"))
        .unwrap();
    assert_eq!(skill.steps.len(), 2);
    let raw = std::fs::read_to_string(path).unwrap();
    osminiai::skills::parse_skill_json(&raw).unwrap();
}

#[test]
fn approval_gate_allow_deny_timeout() {
    let dir = tempdir().unwrap();
    let gate = Arc::new(ApprovalGate::new(dir.path().to_path_buf()));
    assert_eq!(
        gate.require("delete", "Delete a.txt", Some("default"), json!({}))
            .unwrap(),
        ApprovalDecision::Allow
    );

    gate.set_enabled(true).unwrap();
    gate.set_timeout_ms(1_200).unwrap();
    let waiter = gate.clone();
    let handle = thread::spawn(move || {
        waiter.require("delete", "Delete 3 files", Some("default"), json!({}))
    });
    thread::sleep(Duration::from_millis(80));
    let pending = gate.pending();
    assert_eq!(pending.len(), 1);
    gate.decide(&pending[0].id, ApprovalDecision::Allow).unwrap();
    assert_eq!(handle.join().unwrap().unwrap(), ApprovalDecision::Allow);

    let waiter = gate.clone();
    let handle = thread::spawn(move || waiter.require("install", "Install jq", None, json!({})));
    thread::sleep(Duration::from_millis(80));
    gate.decide_latest(ApprovalDecision::Deny).unwrap();
    assert!(handle.join().unwrap().is_err());

    gate.set_timeout_ms(250).unwrap();
    assert!(gate
        .require("write", "Write outside the workspace", Some("default"), json!({}))
        .is_err());
}

#[tokio::test]
async fn approval_http_endpoints_and_timeout() {
    let (_dir, kernel) = boot().await;
    kernel.approvals().set_enabled(true).unwrap();
    kernel.approvals().set_timeout_ms(400).unwrap();
    let kernel2 = kernel.clone();
    let waiter = tokio::task::spawn_blocking(move || {
        kernel2.vfs_write("default", "keep.txt", b"ok").unwrap();
        kernel2.vfs_delete("default", "keep.txt")
    });
    let base = spawn_server(kernel.clone()).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let pending: Value = reqwest::get(format!("{base}/api/approvals"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pending["ok"], true);
    let id = pending["pending"][0]["id"].as_str().unwrap().to_string();
    let decided: Value = reqwest::Client::new()
        .post(format!("{base}/api/approvals/{id}/decide"))
        .json(&json!({"decision": "allow"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(decided["ok"], true);
    waiter.await.unwrap().unwrap();

    kernel.vfs_write("default", "gone.txt", b"x").unwrap();
    let kernel3 = kernel.clone();
    let timed = tokio::task::spawn_blocking(move || kernel3.vfs_delete("default", "gone.txt"));
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(timed.await.unwrap().is_err());
}

#[tokio::test]
async fn recorder_http_round_trip() {
    let (_dir, kernel) = boot().await;
    let base = spawn_server(kernel.clone()).await;
    let started: Value = reqwest::Client::new()
        .post(format!("{base}/api/recorder/start"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(started["recorder"]["recording"], true);
    kernel.vfs_write("default", "note.txt", b"hello").unwrap();
    let saved: Value = reqwest::Client::new()
        .post(format!("{base}/api/recorder/save"))
        .json(&json!({"name": "note-skill"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved["ok"], true);
    osminiai::skills::parse_skill_value(saved["skill"].clone()).unwrap();
}

async fn spawn_ollama_mock() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let req = String::from_utf8_lossy(&buf);
                let body = if req.contains("/api/tags") {
                    r#"{"models":[{"name":"llama3.2"}]}"#
                } else if req.contains("numbered controls") {
                    r#"{"response":"1"}"#
                } else {
                    r#"{"response":"Updated layout CSS"}"#
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn local_ai_mock_and_offline_fallback() {
    let dir = tempdir().unwrap();
    let client = LocalAiClient::new(dir.path().to_path_buf());
    let fallback = client.summarize("Wrote notes.txt").await;
    assert!(fallback.contains("Wrote notes.txt"));

    let endpoint = spawn_ollama_mock().await;
    client
        .save_config(&LocalAiConfig {
            enabled: true,
            auto_detect: true,
            endpoint: endpoint.clone(),
            model: "llama3.2".into(),
            timeout_ms: 1500,
        })
        .unwrap();
    let status = client.status().await;
    assert!(status.reachable);
    assert_eq!(
        client.snapshot_name("css files changed").await,
        "Updated layout CSS"
    );

    client
        .save_config(&LocalAiConfig {
            enabled: true,
            endpoint: "http://127.0.0.1:9".into(),
            timeout_ms: 200,
            ..LocalAiConfig::default()
        })
        .unwrap();
    let offline = client.status().await;
    assert!(!offline.reachable);
    assert_eq!(client.snapshot_name("").await, "Saved snapshot");

    let (_home, kernel) = boot().await;
    let base = spawn_server(kernel).await;
    let body: Value = reqwest::get(format!("{base}/api/local-ai/status"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["ok"], true);
}
