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
    assert_eq!(body.matches("class=\"routing\"").count(), 1);
    let team = body.find("<section id=\"team\"").unwrap();
    assert!(body.find("id=\"agents\"").unwrap() > team);
    assert!(body.find("id=\"agent-help\"").unwrap() > team);
    let skills = body.find("<section id=\"skills\"").unwrap();
    assert!(body.find("id=\"record-toggle\"").unwrap() > skills);
    assert!(body.contains("Desktop Mini"));
    assert!(body.contains("Stop OSminiAI"));
    assert!(body.contains("Run Skill"));
    assert!(body.contains("Import Workflow / Pipeline"));
    assert!(body.contains("Choose JSON file"));
    assert!(body.contains("Install custom tool"));
    assert!(body.contains(">Tools<"));
    assert!(body.contains("escapeHtml"));
    assert!(body.contains("Auto-update"));
    assert!(body.contains("Check for updates"));
    assert!(body.contains("Install update &amp; restart"));
    assert!(body.contains("/api/update/status"));
    assert!(body.contains("Record as Skill"));
    assert!(body.contains("Ask before risky actions"));
    assert!(body.contains("Optional local AI"));
    assert!(body.contains("wake-approvals"));
    assert!(body.contains("Copy wake setup"));
    assert!(body.contains("osminiai team wake register"));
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
async fn events_stream_ends_when_companion_requests_shutdown() {
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use osminiai::companion::CompanionHub;
    use osminiai::updater::UpdateHub;
    use tower::ServiceExt;

    let (dir, kernel) = boot().await;
    let home = dir.path().to_path_buf();
    let (hub, _) = CompanionHub::new(home.clone(), false);
    let app = osminiai::server::router_with(kernel, hub.clone(), UpdateHub::new(home, false));
    let request = Request::get("/v1/events").body(Body::empty()).unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let body = to_bytes(response.into_body(), usize::MAX);
    tokio::pin!(body);
    assert!(tokio::time::timeout(Duration::from_millis(25), &mut body)
        .await
        .is_err());
    hub.request_shutdown();
    tokio::time::timeout(Duration::from_millis(500), body)
        .await
        .expect("shutdown must wake a pending SSE read")
        .unwrap();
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
        .env("OSMINIAI_USER_DIR", dir.path().join("user"))
        .env("OSMINIAI_TTS", "off")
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
        .env("OSMINIAI_USER_DIR", dir.path().join("user"))
        .env("OSMINIAI_TTS", "off")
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
        .env("OSMINIAI_USER_DIR", dir.path().join("user"))
        .env("OSMINIAI_TTS", "off")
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
    assert_eq!(companion["speak_team_replies"], true);
    assert_eq!(companion["voice_engine"], "mini");
    assert!(companion["status"].as_str().unwrap().contains("Ready"));

    let (status, updated) = post_json(
        &format!("{base}/api/companion"),
        json!({"visible": false, "bubble": false, "speak_team_replies": false, "voice_engine": "windows"}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(updated["visible"], false);
    assert_eq!(updated["bubble"], false);
    assert_eq!(updated["speak_team_replies"], false);
    assert_eq!(updated["voice_engine"], "windows");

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
    assert_eq!(update["current_version"], env!("CARGO_PKG_VERSION"));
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
async fn shutdown_endpoint_stops_ui_server_with_open_events_stream() {
    let dir = tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    let mut child = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .env("OSMINIAI_USER_DIR", dir.path().join("user"))
        .env("OSMINIAI_TTS", "off")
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

    let workspace = dir.path().join("desktop.json");
    let user = dir.path().join("user/desktop.json");
    let data: Value = serde_json::from_slice(&std::fs::read(&workspace).unwrap()).unwrap();
    assert_eq!(data["pid"], child.id().unwrap());
    assert_eq!(data["port"], port);
    assert_eq!(data["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(data["url"], format!("http://127.0.0.1:{port}"));
    assert_eq!(
        std::fs::read(&user).unwrap(),
        std::fs::read(&workspace).unwrap()
    );

    let run = |args: &[&str], home: &std::path::Path, override_url: Option<&str>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_osminiai"));
        cmd.current_dir(dir.path())
            .env("OSMINIAI_HOME", home)
            .env("OSMINIAI_USER_DIR", dir.path().join("user"))
            .env_remove("OSMINIAI_URL")
            .arg("companion")
            .args(args);
        if let Some(url) = override_url {
            cmd.env("OSMINIAI_URL", url);
        }
        cmd
    };
    let missing = dir.path().join("missing");
    let status = ["status", "--json"];
    let bad = "http://127.0.0.1:0";
    let good = data["url"].as_str().unwrap();
    let say = run(
        &[
            "say",
            "Running tests",
            "--agent",
            "Codex",
            "--ttl",
            "30",
            "--json",
        ],
        &missing,
        None,
    )
    .output()
    .await
    .unwrap();
    assert!(say.status.success(), "{:?}", say.stderr);
    let reply: Value = serde_json::from_slice(&say.stdout).unwrap();
    assert_eq!(reply["speech"], "Codex: Running tests");
    assert!(!missing.exists());
    assert!(!dir.path().join(".osminiai").exists());
    std::fs::write(&user, json!({"pid":0,"url":bad}).to_string()).unwrap();
    assert!(run(&status, dir.path(), None)
        .output()
        .await
        .unwrap()
        .status
        .success());
    assert!(!run(&status, dir.path(), Some(bad))
        .output()
        .await
        .unwrap()
        .status
        .success());
    assert!(run(
        &["clear", "--agent", "Codex", "--url", good],
        dir.path(),
        Some(bad)
    )
    .output()
    .await
    .unwrap()
    .status
    .success());
    let stale = run(&status, &missing, None).output().await.unwrap();
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("stale discovery file"));

    let events = reqwest::get(format!("{good}/v1/events")).await.unwrap();
    assert_eq!(events.headers()["content-type"], "text/event-stream");
    let started = std::time::Instant::now();
    let stopped = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/api/shutdown"))
        .send()
        .await
        .unwrap();
    assert_eq!(stopped.status().as_u16(), 200);

    tokio::time::timeout(Duration::from_secs(1), events.bytes())
        .await
        .expect("activity stream stayed open during shutdown")
        .unwrap();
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
    assert!(started.elapsed() < Duration::from_millis(2400));
    assert!(!workspace.exists());
    assert!(user.exists(), "another process owns this file");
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

#[tokio::test]
async fn external_companion_feed() {
    let (_dir, kernel) = boot().await;
    let base = spawn_server(kernel.clone()).await;
    let client = reqwest::Client::new();
    let api = format!("{base}/api/companion");
    let url = format!("{api}/status");
    let post = |v: Value| client.post(&url).json(&v).send();
    let get = || client.get(&api).send();
    let native = get().await.unwrap().json::<Value>().await.unwrap();
    for bad in [
        json!({}),
        json!({"message":" \n "}),
        json!({"message":"x","state":"bogus"}),
        json!({"message":"x","ttl_secs":-1}),
    ] {
        let res = post(bad).await.unwrap();
        assert_eq!(res.status(), 400);
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }
    for req in [client.post(&url), client.delete(&url)] {
        assert_eq!(
            req.header("host", "example.com")
                .json(&json!({"message":"x"}))
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
    }
    let work = post(json!({"agent":" Codex ","message":" Running\n\t tests "}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(work["speech"], "Codex: Running tests");
    assert_eq!(work["status"], work["speech"]);
    assert_eq!(work["working"], true);
    assert_eq!(work["talking"], true);
    assert_eq!(kernel.activity_recent(1)[0].kind, "companion_status");
    let done = post(json!({"agent":"B","message":"OK","state":"done"}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(done["working"], false);
    assert_eq!(done["talking"], true);
    assert_eq!(done["external_agents"][1]["agent"], "Codex");
    let error = post(json!({"agent":"B","message":"failed","state":"error"}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(error["external_active"]["state"], "error");
    let idle = post(json!({"agent":"B","message":"bye","state":"idle"}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(idle["speech"], work["speech"]);
    let anon = post(json!({"message":"hello","ttl_secs":0}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(anon["speech"], "hello");
    assert_eq!(anon["entry"]["agent"], "External Agent");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(
        get().await.unwrap().json::<Value>().await.unwrap()["speech"],
        work["speech"]
    );
    let mcp = client.post(format!("{base}/mcp")).json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"companion_say","arguments":{"message":"msg","agent":"MCP"}}})).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(mcp["result"]["isError"], false);
    assert_eq!(
        get().await.unwrap().json::<Value>().await.unwrap()["speech"],
        "MCP: msg"
    );
    let cleared = client
        .delete(&url)
        .query(&[("agent", "MCP")])
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(cleared["speech"], work["speech"]);
    let cleared = client
        .delete(&url)
        .json(&json!({"agent":"Codex"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(cleared["external_active"].is_null());
    assert_eq!(cleared["speech"], native["speech"]);
    post(json!({"message":"hello"})).await.unwrap();
    let cleared = post(json!({"clear":true}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(cleared["external_agents"], json!([]));
}

#[tokio::test]
async fn stdio_companion_forwarding() {
    use tokio::io::AsyncWriteExt;
    let (_dir, kernel) = boot().await;
    let base = spawn_server(kernel).await;
    let cwd = tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .current_dir(cwd.path())
        .env_remove("OSMINIAI_URL")
        .env("OSMINIAI_HOME", cwd.path())
        .env("OSMINIAI_USER_DIR", cwd.path().join("user"))
        .args(["--memory-only", "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    for id in [1, 2] {
        if id == 2 {
            std::fs::write(
                cwd.path().join("desktop.json"),
                json!({"url":base}).to_string(),
            )
            .unwrap();
        }
        let request = json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
            "name":"companion_say","arguments":{"agent":"Bot","message":"checking"}
        }});
        stdin
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["result"]["isError"], id == 1, "{reply}");
    }
    let status = reqwest::get(format!("{base}/api/companion"))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(status["speech"], "Bot: checking");
}

#[test]
fn remote_defaults_and_legacy_prefs() {
    use osminiai::companion::CompanionPrefs;
    let legacy: CompanionPrefs = serde_json::from_str(r#"{"visible":false}"#).unwrap();
    assert!(!legacy.visible);
    for prefs in [legacy, CompanionPrefs::default()] {
        assert!(!prefs.remote_enabled);
        assert_eq!(prefs.remote_token, None);
        assert_eq!(prefs.remote_port, None);
    }
}

#[tokio::test]
async fn remote_agent_feed() {
    let (dir, kernel) = boot().await;
    // Occupy the interface the product will bind (honours OSMINIAI_FEED_BIND).
    let bind = std::env::var("OSMINIAI_FEED_BIND").unwrap_or_else(|_| "0.0.0.0".into());
    let busy = TcpListener::bind((bind.as_str(), 0)).await.unwrap();
    let occupied = busy.local_addr().unwrap().port();
    osminiai::companion::CompanionPrefs {
        remote_port: Some(occupied),
        ..Default::default()
    }
    .save(dir.path());
    let control = format!("{}/api/companion/remote", spawn_server(kernel).await);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for req in [
        client.get(&control),
        client.post(&control).json(&json!({"enabled":true})),
    ] {
        assert_eq!(
            req.header("Host", "100.64.0.1:7420")
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
    }
    let change = |body: Value| {
        let req = client.post(&control).json(&body);
        async move { req.send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let info = change(json!({"enabled":true})).await;
    assert_eq!(info["running"], true);
    let token = info["token"].as_str().unwrap();
    assert_eq!(token.len(), 64);
    let port = info["port"].as_u64().unwrap() as u16;
    assert_ne!(port, occupied);
    let base = format!("http://127.0.0.1:{port}");
    let get = format!("{base}/api/companion");
    let status = format!("{get}/status");
    for req in [
        client.get(&get),
        client.post(&status).body("bad"),
        client.get(format!("{base}/unknown")),
    ] {
        let res = req.send().await.unwrap();
        assert_eq!(res.status(), 401);
        assert_eq!(res.headers()["www-authenticate"], "Bearer");
        assert_eq!(
            res.json::<Value>().await.unwrap(),
            json!({"ok":false,"error":"unauthorized"})
        );
    }
    for req in [client.get(&get), client.post(&status)] {
        assert_eq!(
            req.bearer_auth("x".repeat(64))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    for path in [
        "/api/shutdown",
        "/api/files",
        "/v1/status",
        "/mcp",
        "/api/companion/remote",
        "/rpc",
        "/",
    ] {
        for req in [
            client.get(format!("{base}{path}")),
            client.post(format!("{base}{path}")),
        ] {
            assert_eq!(req.bearer_auth(token).send().await.unwrap().status(), 404);
        }
    }
    assert_eq!(
        client
            .post(&get)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .post(&status)
            .bearer_auth(token)
            .header("Host", "100.70.1.2:7429")
            .json(&json!({"message":"Testing"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let res = client.get(&get).bearer_auth(token).send().await.unwrap();
    assert_eq!(res.status(), 200);
    let text = res.text().await.unwrap();
    assert!(text.contains("Testing"));
    assert!(!text.contains(token) && !text.contains("remote_token"));
    assert_eq!(
        client
            .delete(&status)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    for explicit in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_osminiai"));
        cmd.env("OSMINIAI_HOME", dir.path())
            .env("OSMINIAI_USER_DIR", dir.path())
            .env("OSMINIAI_URL", "http://127.0.0.1:1")
            .env("OSMINIAI_COMPANION_URL", &base)
            .env("OSMINIAI_TOKEN", token)
            .args(["companion", "status", "--json"]);
        if explicit {
            cmd.env("OSMINIAI_TOKEN", "wrong").args(["--token", token]);
        }
        let out = cmd.output().await.unwrap();
        assert!(out.status.success());
        assert!(!String::from_utf8_lossy(&out.stdout).contains(token));
        assert!(!String::from_utf8_lossy(&out.stderr).contains(token));
    }
    let rotated = change(json!({"rotate_token":true})).await;
    assert_eq!(
        client
            .get(&get)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .get(&get)
            .bearer_auth(rotated["token"].as_str().unwrap())
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let off = change(json!({"enabled":false})).await;
    assert_eq!(off["running"], false);
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err());
    let prefs = osminiai::companion::CompanionPrefs::load(dir.path());
    assert!(!prefs.remote_enabled);
    assert_eq!(prefs.remote_token.as_deref(), rotated["token"].as_str());
}
