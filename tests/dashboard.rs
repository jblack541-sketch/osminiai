use osminiai::config::KernelConfig;
use osminiai::server::{router, ui_bind};
use osminiai::Kernel;
use serde_json::{json, Value};
use std::process::Stdio;
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;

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

async fn get(url: &str) -> (u16, String, String) {
    let response = reqwest::Client::new().get(url).send().await.unwrap();
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let body = response.text().await.unwrap();
    (status, content_type, body)
}

async fn post_json(url: &str, body: Value) -> (u16, Value) {
    let response = reqwest::Client::new()
        .post(url)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let value = response.json::<Value>().await.unwrap_or(json!({}));
    (status, value)
}

#[test]
fn ui_bind_defaults_to_localhost_port() {
    assert_eq!(ui_bind("127.0.0.1", 7777).unwrap(), "127.0.0.1:7777");
    assert_eq!(ui_bind("localhost", 7777).unwrap(), "127.0.0.1:7777");
    assert_eq!(ui_bind("127.0.0.1:8888", 7777).unwrap(), "127.0.0.1:8888");
}

#[tokio::test]
async fn ui_serves_html_dashboard() {
    let (_dir, kernel) = boot().await;
    let base = spawn_server(kernel).await;
    let (status, content_type, body) = get(&format!("{base}/ui")).await;
    assert_eq!(status, 200);
    assert!(
        content_type.starts_with("text/html"),
        "content-type was {content_type}"
    );
    assert!(body.contains("OSminiAI"));
    assert!(body.contains("Run Quick Demo"));
    assert!(body.contains("Desktop Mini"));
    assert!(body.contains("Stop OSminiAI"));
    assert!(body.contains("Run Skill"));
    assert!(body.contains("Import Workflow / Pipeline"));
    assert!(body.contains("Choose JSON file"));
    assert!(body.contains("Install custom tool"));
    assert!(body.contains(">Tools<"));
    assert!(body.contains("escapeHtml"));
    assert!(body.contains("Auto-update"));
    assert!(body.contains("Check / Install Update"));
    assert!(body.contains("/api/update/status"));
    assert!(body.contains("Record as Skill"));
    assert!(body.contains("Ask before risky actions"));
    assert!(body.contains("Optional local AI"));
}

#[tokio::test]
async fn dashboard_api_covers_sessions_vfs_snapshots_activity_demo_adapters() {
    let (_dir, kernel) = boot().await;
    let base = spawn_server(kernel).await;

    let (status, _, body) = get(&format!("{base}/v1/sessions")).await;
    assert_eq!(status, 200);
    let sessions: Value = serde_json::from_str(&body).unwrap();
    assert!(sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["id"] == "default"));

    let (status, created) = post_json(
        &format!("{base}/v1/vfs/file"),
        json!({"session":"default","path":"notes/hello.txt","content":"hello dashboard"}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(created["ok"], true);

    let (status, _, body) = get(&format!(
        "{base}/v1/vfs/file?session=default&path=notes/hello.txt"
    ))
    .await;
    assert_eq!(status, 200);
    let file: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(file["content"], "hello dashboard");

    let (status, _, body) = get(&format!("{base}/v1/vfs/tree?session=default")).await;
    assert_eq!(status, 200);
    let tree: Value = serde_json::from_str(&body).unwrap();
    assert!(tree["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["path"] == "notes/hello.txt"));

    let (status, snap) = post_json(
        &format!("{base}/v1/snapshots"),
        json!({"session":"default","name":"before-edit"}),
    )
    .await;
    assert_eq!(status, 200);
    let snap_id = snap["snapshot"]["id"].as_str().unwrap().to_string();

    let (status, _) = post_json(
        &format!("{base}/v1/vfs/file"),
        json!({"session":"default","path":"notes/hello.txt","content":"mutated"}),
    )
    .await;
    assert_eq!(status, 200);

    let (status, _, body) = get(&format!(
        "{base}/v1/snapshots/diff?session=default&id={snap_id}"
    ))
    .await;
    assert_eq!(status, 200);
    let diff: Value = serde_json::from_str(&body).unwrap();
    assert!(!diff["diff"].as_array().unwrap().is_empty());

    let (status, rolled) = post_json(
        &format!("{base}/v1/snapshots/rollback"),
        json!({"session":"default","id": snap_id}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(rolled["ok"], true);

    let (status, _, body) = get(&format!(
        "{base}/v1/vfs/file?session=default&path=notes/hello.txt"
    ))
    .await;
    assert_eq!(status, 200);
    let restored: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(restored["content"], "hello dashboard");

    let client = reqwest::Client::new();
    let deleted = client
        .delete(format!(
            "{base}/v1/vfs/file?session=default&path=notes/hello.txt"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status().as_u16(), 200);

    let (status, _, body) = get(&format!("{base}/v1/status?session=default")).await;
    assert_eq!(status, 200);
    let status_json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(status_json["ok"], true);
    assert_eq!(status_json["name"], "OSminiAI");
    assert!(status_json["counts"]["adapters_total"].as_u64().unwrap() >= 1);

    let (status, _, body) = get(&format!("{base}/v1/activity?session=default")).await;
    assert_eq!(status, 200);
    let activity: Value = serde_json::from_str(&body).unwrap();
    assert!(!activity["events"].as_array().unwrap().is_empty());

    let (status, demo) = post_json(
        &format!("{base}/v1/demo"),
        json!({"session":"default","pace_ms": 0}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(demo["ok"], true);
    assert_eq!(demo["report"]["restored"], "Hello from OSminiAI");
    assert_eq!(demo["report"]["wasm_result"], "I32(42)");

    let (status, _, body) = get(&format!("{base}/v1/adapters")).await;
    assert_eq!(status, 200);
    let adapters: Value = serde_json::from_str(&body).unwrap();
    assert!(!adapters["adapters"].as_array().unwrap().is_empty());

    let (status, _, body) = get(&format!("{base}/v1/connect")).await;
    assert_eq!(status, 200);
    assert!(body.contains("mcp"));
    assert!(body.contains("Cursor") || body.contains("osminiai"));

    let (status, _, body) = get(&format!("{base}/v1/snapshots?session=default")).await;
    assert_eq!(status, 200);
    let snaps: Value = serde_json::from_str(&body).unwrap();
    assert!(!snaps["snapshots"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn events_endpoint_streams_activity() {
    let (_dir, kernel) = boot().await;
    kernel
        .vfs_write("default", "live.txt", b"watch me")
        .unwrap();
    let base = spawn_server(kernel).await;
    let mut response = reqwest::Client::new()
        .get(format!("{base}/v1/events"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(
        content_type.contains("text/event-stream"),
        "content-type was {content_type}"
    );
    let chunk = tokio::time::timeout(Duration::from_secs(2), response.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&chunk);
    assert!(text.contains("data:"), "sse chunk was {text}");
}

#[tokio::test]
async fn cli_ui_help_and_dashboard_boot() {
    let help = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args(["ui", "--help"])
        .output()
        .await
        .unwrap();
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--port"));
    assert!(stdout.contains("--bind"));
    assert!(stdout.contains("--no-open"));
    assert!(stdout.contains("--browser"));
    assert!(stdout.contains("--no-mini"));
    assert!(stdout.contains("--no-update-check"));
    assert!(stdout.contains("--memory-only") || stdout.contains("memory-only"));

    let serve_help = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args(["serve", "--help"])
        .output()
        .await
        .unwrap();
    assert!(serve_help.status.success());
    let serve_out = String::from_utf8_lossy(&serve_help.stdout);
    assert!(serve_out.contains("--open"));

    let dir = tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    let mut child = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args([
            "--home",
            dir.path().to_str().unwrap(),
            "--memory-only",
            "--session",
            "default",
            "ui",
            "--port",
            &port.to_string(),
            "--bind",
            "127.0.0.1",
            "--no-open",
            "--no-mini",
            "--no-update-check",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let url = format!("http://127.0.0.1:{port}/ui");
    let mut last_err = String::new();
    let mut ok = false;
    for _ in 0..40 {
        match reqwest::get(&url).await {
            Ok(resp) if resp.status().as_u16() == 200 => {
                let body = resp.text().await.unwrap();
                assert!(body.contains("OSminiAI"));
                ok = true;
                break;
            }
            Ok(resp) => last_err = format!("status {}", resp.status()),
            Err(err) => last_err = err.to_string(),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = child.kill().await;
    assert!(ok, "dashboard did not start: {last_err}");
}

#[tokio::test]
async fn cli_no_args_starts_dashboard() {
    let dir = tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args([
            "--home",
            dir.path().to_str().unwrap(),
            "--memory-only",
            "--no-update-check",
            "--no-mini",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let stdout = child.stdout.take().expect("stdout");
    let mut lines = BufReader::new(stdout).lines();
    let mut dashboard_url = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), lines.next_line()).await {
            Ok(Ok(Some(line))) => {
                if let Some(url) = line.strip_prefix("OSminiAI dashboard: ") {
                    dashboard_url = Some(url.trim().to_string());
                    break;
                }
            }
            Ok(Ok(None)) => break,
            Ok(Err(err)) => panic!("failed to read dashboard banner: {err}"),
            Err(_) => {}
        }
    }

    let url = dashboard_url.expect("no-arg launch should print the dashboard URL");
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    assert!(url.ends_with("/ui"), "{url}");

    let mut last_err = String::new();
    let mut ok = false;
    for _ in 0..40 {
        match reqwest::get(&url).await {
            Ok(resp) if resp.status().as_u16() == 200 => {
                let body = resp.text().await.unwrap();
                assert!(body.contains("OSminiAI"));
                ok = true;
                break;
            }
            Ok(resp) => last_err = format!("status {}", resp.status()),
            Err(err) => last_err = err.to_string(),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = child.kill().await;
    assert!(ok, "no-arg dashboard did not start: {last_err}");
}

#[tokio::test]
async fn headless_serve_still_exposes_health() {
    let dir = tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let bind = format!("127.0.0.1:{port}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args([
            "--home",
            dir.path().to_str().unwrap(),
            "--memory-only",
            "serve",
            "--bind",
            &bind,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let url = format!("http://{bind}/health");
    let mut ok = false;
    for _ in 0..40 {
        if let Ok(resp) = reqwest::get(&url).await {
            if resp.status().as_u16() == 200 {
                ok = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = child.kill().await;
    assert!(ok, "headless serve /health failed");
}

#[tokio::test]
async fn companion_and_shutdown_endpoints_are_localhost_controls() {
    let (_dir, kernel) = boot().await;
    let base = spawn_server(kernel).await;

    let (status, _, body) = get(&format!("{base}/api/companion")).await;
    assert_eq!(status, 200);
    let companion: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(companion["ok"], true);
    assert_eq!(companion["visible"], true);
    assert_eq!(companion["bubble"], true);
    assert!(companion["status"].as_str().unwrap().contains("Ready"));

    let (status, updated) = post_json(
        &format!("{base}/api/companion"),
        json!({"visible": false, "bubble": false}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(updated["visible"], false);
    assert_eq!(updated["bubble"], false);

    let (status, shown) = post_json(
        &format!("{base}/api/companion"),
        json!({"visible": true, "bubble": true}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(shown["visible"], true);
    assert_eq!(shown["bubble"], true);

    let (status, _, body) = get(&format!("{base}/api/update/status")).await;
    assert_eq!(status, 200);
    let update: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(update["ok"], true);
    assert_eq!(update["current_version"], "1.8.0");
    assert_eq!(update["auto_update"], true);

    let (status, configured) = post_json(
        &format!("{base}/api/update/config"),
        json!({"auto_update": false}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(configured["auto_update"], false);
}

#[tokio::test]
async fn shutdown_endpoint_stops_ui_server() {
    let dir = tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    let mut child = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args([
            "--home",
            dir.path().to_str().unwrap(),
            "--memory-only",
            "ui",
            "--port",
            &port.to_string(),
            "--bind",
            "127.0.0.1",
            "--no-open",
            "--no-mini",
            "--no-update-check",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let health = format!("http://127.0.0.1:{port}/health");
    let mut ready = false;
    for _ in 0..40 {
        if let Ok(resp) = reqwest::get(&health).await {
            if resp.status().as_u16() == 200 {
                ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "ui server did not start");

    let stopped = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/api/shutdown"))
        .send()
        .await
        .unwrap();
    assert_eq!(stopped.status().as_u16(), 200);

    let mut exited = false;
    for _ in 0..40 {
        if child.try_wait().unwrap().is_some() {
            exited = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if !exited {
        let _ = child.kill().await;
    }
    assert!(exited, "shutdown endpoint did not stop osminiai");
}

#[tokio::test]
async fn cli_help_lists_no_mini_and_headless_commands_stay_headless() {
    let help = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args(["--help"])
        .output()
        .await
        .unwrap();
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--no-mini") || stdout.contains("no-mini"));

    let serve_help = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args(["serve", "--help"])
        .output()
        .await
        .unwrap();
    assert!(serve_help.status.success());
    let serve_out = String::from_utf8_lossy(&serve_help.stdout);
    assert!(!serve_out.contains("dashboard:"));
}
