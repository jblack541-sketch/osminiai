use std::process::Command;
#[tokio::test]
async fn team_storage_is_hidden_from_overlapping_mounts() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let mut cfg = osminiai::KernelConfig::new(home.clone());
    cfg.memory_only = true;
    let k = osminiai::Kernel::boot(cfg).await.unwrap();
    k.mount_add(dir.path().to_str().unwrap(), "parent", false)
        .unwrap();
    let path = "mounts/parent/home/team/history.json";
    std::fs::create_dir_all(home.join("team")).unwrap();
    std::fs::write(home.join("team/history.json"), "{}").unwrap();
    // No named secrets and remote MCP off: Team storage alone must hide the mount.
    assert!(!home.join("private-secrets").exists());
    assert!(k.vfs_read("default", path).is_err());
}
#[test]
fn offline_exit() {
    let dir = tempfile::tempdir().unwrap();
    let run = |strict: bool, connected: bool| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_osminiai"));
        c.env("OSMINIAI_HOME", dir.path())
            .env("OSMINIAI_USER_DIR", dir.path())
            .env_remove("OSMINIAI_TEAM_TOKEN")
            .env_remove("OSMINIAI_TEAM_URL")
            .env_remove("OSMINIAI_TEAM_PROXY")
            .args([
                "team",
                "post",
                "--bot",
                &uuid::Uuid::new_v4().to_string(),
                "--doing",
                "test",
            ]);
        if connected {
            c.env("OSMINIAI_TEAM_URL", "http://localhost:0")
                .env("OSMINIAI_TEAM_TOKEN", uuid::Uuid::new_v4().to_string());
        }
        if strict {
            c.arg("--strict");
        }
        c.output().unwrap()
    };
    for connected in [false, true] {
        let result = run(false, connected);
        assert!(result.status.success() && result.stdout.is_empty() && result.stderr.is_empty());
        assert!(!run(true, connected).status.success());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn join_checks_without_reading_and_remembers_the_bot() {
    use axum::{http::HeaderMap, routing::post, Json, Router};
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use serde_json::{json, Value};

    let dir = tempfile::tempdir().unwrap();
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let token = uuid::Uuid::new_v4().to_string();
    let invite = json!({"bot":"Test bot","token":token,"urls":["http://127.0.0.1:0",url]});
    let code = format!("osm1.{}", URL_SAFE_NO_PAD.encode(invite.to_string()));
    let expected = format!("Bearer {token}");
    let app = Router::new()
        .route(
            "/api/team/check",
            post(move |headers: HeaderMap| async move {
                Json(json!({"ok": headers["authorization"] == expected}))
            }),
        )
        .route(
            "/api/team/post",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["bot"], "Test bot");
                Json(json!({"ok":true}))
            }),
        );
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_osminiai"))
            .env("OSMINIAI_HOME", dir.path())
            .env("OSMINIAI_USER_DIR", dir.path())
            .env_remove("OSMINIAI_BOT")
            .env_remove("OSMINIAI_TEAM_TOKEN")
            .env_remove("OSMINIAI_TEAM_URL")
            .env_remove("OSMINIAI_TEAM_PROXY")
            .arg("team")
            .args(args)
            .output()
            .unwrap()
    };
    assert!(!run(&["join", "invalid"]).status.success());
    let result = run(&["join", &code]);
    assert!(result.status.success());
    let out = String::from_utf8(result.stdout).unwrap();
    assert!(!out.contains(&token) && !out.contains(&code));
    assert!(out.contains("osminiai team inbox --bot \"Test bot\""));
    assert!(run(&["post", "--doing", "Done", "--strict"])
        .status
        .success());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = dir.path().join("team-client/connection.json");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
    }
    server.abort();
}
