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
        assert!(!result.status.success() && result.stdout.is_empty() && !result.stderr.is_empty());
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
            post(move |headers: HeaderMap,Json(q):Json<Value>| async move {
                Json(json!({"ok": headers["authorization"] == expected,"exists":q["message_id"]=="abc","route_outputs":q["bot"]=="On"}))
            }),
        )
        .route(
            "/api/team/post",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["bot"], "Test bot");
                assert!(body["dedupe_key"].is_string());
 Json(json!({"ok":true,"message_id":"abc","duplicate":false,"time":"2026-01-01T00:00:00Z","route_outputs":false}))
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
    let parse = |args: &[&str]| serde_json::from_slice::<Value>(&run(args).stdout).unwrap();
    assert!(String::from_utf8(run(&["post", "--doing", "Hello"]).stdout)
        .unwrap()
        .starts_with("posted abc at 2026-01-01T00:00:00Z to http"));
    assert_eq!(
        parse(&["post", "--doing", "Hello", "--json"])["duplicate"],
        false
    );
    assert_eq!(
        parse(&["sent", "--json", "--limit", "1"])[0]["message_id"],
        "abc"
    );
    assert_eq!(parse(&["status", "abc"])["exists"], true);
    assert_eq!(run(&["route"]).status.code(), Some(3));
    assert_eq!(run(&["route", "--bot", "On"]).stdout, b"on\n");
    assert_eq!(parse(&["route", "--json"])["route_outputs"], false);
    assert_eq!(
        parse(&["post", "--doing", "Hi", "--link", "//bad", "--json"])["ok"],
        false
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = dir.path().join("team-client/connection.json");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
    }
    std::fs::remove_file(dir.path().join("team-client/connection.json")).unwrap();
    std::fs::create_dir_all(dir.path().join("team")).unwrap();
    std::fs::write(
        dir.path().join("team/history.json"),
        json!({"token":token}).to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("companion.json"),
        json!({"remote_port":url.rsplit_once(':').unwrap().1.parse::<u16>().unwrap()}).to_string(),
    )
    .unwrap();
    assert_eq!(
        parse(&["route", "--bot", "On", "--json"])["route_outputs"],
        true
    );
    assert_eq!(parse(&["status", "abc"])["exists"], true);
    for bot in [None, Some(""), Some("box")] {
        let mut connection = json!({"url":url,"token":token});
        if let Some(name) = bot {
            connection["bot"] = json!(name);
        }
        std::fs::write(
            dir.path().join("team-client/connection.json"),
            connection.to_string(),
        )
        .unwrap();
        assert_eq!(
            parse(&["route", "--bot", "On", "--json"])["reachable"],
            true
        );
        assert_eq!(parse(&["status", "abc"])["exists"], true);
        assert_eq!(
            run(&["route"]).status.code(),
            Some(if bot == Some("box") { 3 } else { 1 })
        );
    }
    server.abort();
}

#[test]
fn setup_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["setup", "--yes", "--json"][..],
        &["doctor", "--json"],
        &["usage", "on", "--yes", "--json"],
        &["usage", "off", "--yes", "--json"],
    ] {
        let r = Command::new(env!("CARGO_BIN_EXE_osminiai"))
            .env("OSMINIAI_HOME", dir.path())
            .env("OSMINIAI_USER_DIR", dir.path())
            .env("OSMINIAI_TEAM_URL", "http://localhost:0")
            .args(args)
            .output()
            .unwrap();
        let v: serde_json::Value =
            serde_json::from_slice(&r.stdout).unwrap_or_else(|_| panic!("{:?}", r));
        assert_eq!(v["ok"], r.status.success());
        if args[0] == "doctor" {
            assert!(v["checks"].as_array().unwrap().len() >= 4);
            assert!(v["graphics"].is_object())
        } else {
            assert!(r.status.success())
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_inbox_lifecycle() {
    use serde_json::{json, Value};
    use std::fs;
    let home = tempfile::tempdir().unwrap();
    let mut config = osminiai::KernelConfig::new(home.path().to_owned());
    config.memory_only = true;
    let app = osminiai::server::router(osminiai::Kernel::boot(config).await.unwrap());
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let url = format!("http://{addr}");
    fs::write(
        home.path().join("desktop.json"),
        json!({"url":url,"port":addr.port()}).to_string(),
    )
    .unwrap();
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_osminiai"))
            .env("OSMINIAI_HOME", home.path())
            .env("OSMINIAI_USER_DIR", home.path())
            .env_remove("OSMINIAI_TEAM_TOKEN")
            .env_remove("OSMINIAI_TEAM_URL")
            .env_remove("OSMINIAI_BOT")
            .arg("team")
            .args(args)
            .arg("--json")
            .output()
            .unwrap()
    };
    let cli = |args: &[&str]| {
        let out = run(args);
        assert!(out.status.success(), "{args:?} {out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let client = reqwest::Client::new();
    let post = |path: &str, q: Value| {
        client
            .post(format!("{url}/api/team/{path}"))
            .json(&q)
            .send()
    };
    let get = |path: &str| client.get(format!("{url}/api/team/inbox/{path}")).send();
    assert!(post("route", json!({"bot":"SomeBot","on":true}))
        .await
        .unwrap()
        .status()
        .is_success());
    assert_eq!(cli(&["route", "--bot", "SomeBot"])["route_outputs"], true);
    assert_eq!(cli(&["status", "absent"])["exists"], false);
    assert_eq!(cli(&["sent"]), json!([]));
    for bot in ["SomeBot", "Other", "SomeBot"] {
        post("message", json!({"bot":bot,"text":"hello"}))
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let copy = cli(&["inbox", "clear", "--bot", "SomeBot", "--keep", "1", "--yes"]);
    assert_eq!(copy["count"], 1);
    let row: Value =
        serde_json::from_str(&fs::read_to_string(copy["path"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(
        cli(&["inbox", "--bot", "SomeBot"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(cli(&["inbox", "--all"]).as_array().unwrap().len(), 2);
    let export = cli(&["inbox", "export", "--include-archived"]);
    assert_eq!(
        fs::read_to_string(export["path"].as_str().unwrap())
            .unwrap()
            .lines()
            .count(),
        3
    );
    let archived = get("archive").await.unwrap().json::<Value>().await.unwrap();
    assert!(archived["size_bytes"].as_u64().unwrap() > 0);
    for expected in [1, 0] {
        assert_eq!(
            cli(&["inbox", "restore", "--id", row["id"].as_str().unwrap()])["count"],
            expected
        );
    }
    assert_eq!(
        cli(&["inbox", "clear", "--before", "1970-01-01"])["count"],
        0
    );
    assert_eq!(
        cli(&["inbox", "clear", "--before", "2099-01-01T00:00:00Z"])["count"],
        3
    );
    assert_eq!(cli(&["inbox", "restore", "--bot", "SomeBot"])["count"], 2);
    assert_eq!(cli(&["inbox", "restore", "--all"])["count"], 1);
    assert_eq!(
        get("auto-clear")
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["enabled"],
        false
    );
    post("inbox/auto-clear", json!({"enabled":true,"keep_last":1}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(cli(&["inbox", "--all"]).as_array().unwrap().len(), 1);
    assert_eq!(cli(&["inbox", "clear", "--all"])["count"], 1);
    assert_eq!(
        post("inbox/purge", json!({"all":true}))
            .await
            .unwrap()
            .status(),
        400
    );
    for flag in ["--yes", "--confirm-permanent"] {
        let out = run(&["inbox", "purge", "--all", flag]);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("--confirm-permanent --yes"));
    }
    assert_eq!(
        cli(&["inbox", "purge", "--all", "--yes", "--confirm-permanent"])["count"],
        3
    );
    assert_eq!(
        get("archive").await.unwrap().json::<Value>().await.unwrap()["size_bytes"],
        0
    );
    server.abort();
}

#[test]
fn doctor_without_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .env("OSMINIAI_HOME", dir.path())
        .env("OSMINIAI_USER_DIR", dir.path())
        .env("OSMINIAI_DOCTOR_SIMULATE_NO_VCREDIST", "1")
        .env("PATH", "")
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let checks = report["checks"].as_array().unwrap();
    assert!(checks
        .iter()
        .any(|c| c["name"] == "path" && c["ok"] == true));
    assert!(checks.iter().any(|c| c["name"] == "vc_runtime"
        && c["ok"] == false
        && c["fix"]
            .as_str()
            .unwrap()
            .contains("https://aka.ms/vs/17/release/vc_redist.x64.exe")));
}
