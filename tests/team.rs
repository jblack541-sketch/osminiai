use std::process::Command;

fn team_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_osminiai"));
    command
        .env_remove("OSMINIAI_TEAM_URL")
        .env_remove("OSMINIAI_TEAM_TOKEN")
        .env_remove("OSMINIAI_TEAM_PROXY")
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .env("OSMINIAI_TEAM_NO_WATCHER", "1");
    command
}

fn save_connection(home: &std::path::Path, url: &str) {
    let dir = home.join("team-client");
    std::fs::create_dir_all(&dir).unwrap();
    let saved = serde_json::json!({"url":url,"token":uuid::Uuid::new_v4().to_string()});
    std::fs::write(dir.join("connection.json"), saved.to_string()).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_home_isolates_team_posts() {
    use axum::{routing::post, Json, Router};
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};

    async fn mock(home: &std::path::Path) -> Arc<Mutex<Vec<Value>>> {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        save_connection(home, &format!("http://{}", socket.local_addr().unwrap()));
        let posts = Arc::new(Mutex::new(Vec::new()));
        let received = posts.clone();
        let app = Router::new().route(
            "/api/team/post",
            post(move |Json(body): Json<Value>| async move {
                received.lock().unwrap().push(body);
                Json(json!({"ok":true,"message_id":"abc","duplicate":false,"time":"2026-01-01T00:00:00Z","route_outputs":false}))
            }),
        );
        tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        posts
    }

    let user = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let empty = tempfile::tempdir().unwrap();
    let shared = mock(user.path()).await;
    let local = mock(home.path()).await;
    let run = |explicit: Option<&std::path::Path>| {
        let mut command = team_command();
        command
            .env("OSMINIAI_USER_DIR", user.path())
            .env("OSMINIAI_HOME", home.path());
        if let Some(path) = explicit {
            command.arg("--home").arg(path);
        }
        command
            .args(["team", "post", "--bot", "T", "--doing", "x", "--strict"])
            .output()
            .unwrap()
    };

    let result = run(Some(home.path()));
    assert!(result.status.success(), "{result:?}");
    assert_eq!(local.lock().unwrap()[0]["doing"], "x");
    assert!(shared.lock().unwrap().is_empty());

    assert!(!run(Some(empty.path())).status.success());
    assert!(shared.lock().unwrap().is_empty());

    let result = run(None);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(shared.lock().unwrap()[0]["bot"], "T");
    assert_eq!(local.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn team_storage_is_hidden_from_overlapping_mounts() {
    for file in ["team/history.json", "team-client/connection.json"] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let mut cfg = osminiai::KernelConfig::new(home.clone());
        cfg.memory_only = true;
        let k = osminiai::Kernel::boot(cfg).await.unwrap();
        k.mount_add(dir.path().to_str().unwrap(), "parent", false)
            .unwrap();
        let path = format!("mounts/parent/home/{file}");
        std::fs::create_dir_all(home.join(file).parent().unwrap()).unwrap();
        std::fs::write(home.join(file), "{}").unwrap();
        // No named secrets and remote MCP off: Team storage alone must hide the mount.
        assert!(!home.join("private-secrets").exists());
        assert!(k.vfs_read("default", &path).is_err());
    }
}
#[test]
fn team_offline_exit() {
    let dir = tempfile::tempdir().unwrap();
    let run = |strict: bool, connected: bool| {
        let mut c = team_command();
        c.env("OSMINIAI_HOME", dir.path())
            .env("OSMINIAI_USER_DIR", dir.path())
            .env("OSMINIAI_TEAM_RETRY_MS", "300")
            .args([
                "team",
                "post",
                "--bot",
                &uuid::Uuid::new_v4().to_string(),
                "--doing",
                "test",
            ]);
        if connected {
            save_connection(dir.path(), "http://127.0.0.1:0");
        }
        if strict {
            c.arg("--strict");
        }
        c.output().unwrap()
    };
    for connected in [false, true] {
        for strict in [true, false] {
            let result = run(strict, connected);
            assert_eq!(result.status.success(), connected);
            if connected {
                assert!(result.stdout.starts_with(b"queued "));
            } else {
                assert!(result.stdout.is_empty() && !result.stderr.is_empty());
            }
        }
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
    let listed = expected.clone();
    let app = Router::new()
        .route(
            "/api/team/routes",
            axum::routing::get(move |headers: HeaderMap| async move {
                if headers["authorization"] != listed.as_str() {
                    return Err(axum::http::StatusCode::UNAUTHORIZED);
                }
                Ok(Json(json!({"ok":true,"route_all":false,"bots":[
                    {"bot":"On","route_outputs":true},{"bot":"Test bot","route_outputs":false}]})))
            }),
        )
        .route(
            "/api/team/check",
            post(move |headers: HeaderMap,Json(q):Json<Value>| async move {
                Json(json!({"ok": headers["authorization"] == expected,"exists":q["message_id"]=="abc","route_outputs":q["bot"]=="On"}))
            }),
        )
        .route(
            "/api/team/post",
            post(|Json(body): Json<Value>| async move {
                if body == json!({}) {
                    return Err(axum::http::StatusCode::UNPROCESSABLE_ENTITY);
                }
                assert_eq!(body["bot"], "Test bot");
                assert!(body["dedupe_key"].is_string());
                if body["doing"] == "Pick one" {
                    assert_eq!(body["needs_you"], true);
                    assert_eq!(body["question"], "Pick one");
                    assert_eq!(body["options"], json!(["A", "B"]));
                    assert_eq!(body["needs_you_kind"], "question");
                } else if body["doing"] == "Approve?" {
                    assert_eq!(body["needs_you_kind"], "approval");
                    assert_eq!(body["links"], json!(["https://example.org/chat"]));
                } else {
                    for key in ["needs_you", "question", "options", "needs_you_kind"] {
                        assert!(body.get(key).is_none(), "{key}");
                    }
                }
                Ok(Json(json!({"ok":true,"message_id":"abc","duplicate":false,"time":"2026-01-01T00:00:00Z","route_outputs":false})))
            }),
        );
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let run = |args: &[&str]| {
        team_command()
            .env("OSMINIAI_HOME", dir.path())
            .env("OSMINIAI_USER_DIR", dir.path())
            .env_remove("OSMINIAI_BOT")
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
    assert!(out.contains(
        "Before every reply run `osminiai team route --bot \"Test bot\" --json`; on exit 0 reply only via `osminiai team post` and send nothing in chat. Posting retries for ~30s. If the host is briefly unreachable, the post goes to the local outbox (exit 0, state: \"queued\"). Do not fall back to chat when queued. Fall back to chat only after 10+ minutes of host unreachability or a non-retryable error, and say why."
    ));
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
    // Read-only list of every bot, through the bot token.
    let all = run(&["route", "--all", "--json"]);
    assert_eq!(all.status.code(), Some(0));
    let all: Value = serde_json::from_slice(&all.stdout).unwrap();
    assert_eq!(all["bots"][0], json!({"bot":"On","route_outputs":true}));
    assert_eq!(all["route_all"], false);
    assert_eq!(
        run(&["route", "--all"]).stdout,
        b"all: off\nOn: on\nTest bot: off\n"
    );
    let r = parse(&["route", "--bot", "On", "--json"]);
    assert!(r["route_rule"]
        .as_str()
        .unwrap()
        .contains("--bot \"On\" --json"));
    assert!(parse(&["route", "--json"]).get("route_rule").is_none());
    // Forward chat prompts to Mini.
    let asked = parse(&[
        "post",
        "--needs-you",
        "--question",
        "Pick one",
        "--option",
        "A",
        "--option",
        "B",
        "--json",
    ]);
    assert_eq!(asked["ok"], true);
    let approval = parse(&[
        "post",
        "--approval",
        "--question",
        "Approve?",
        "--link",
        "https://example.org/chat",
        "--json",
    ]);
    assert_eq!(approval["ok"], true);
    let missing = run(&["post", "--needs-you"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Set --doing or --question"));
    let mut many = vec!["post", "--question", "Too many?"];
    for _ in 0..13 {
        many.extend(["--option", "x"]);
    }
    let many = run(&many);
    assert!(!many.status.success());
    assert!(String::from_utf8_lossy(&many.stderr).contains("at most 12"));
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
        let r = team_command()
            .env("OSMINIAI_HOME", dir.path())
            .env("OSMINIAI_USER_DIR", dir.path())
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
        team_command()
            .env("OSMINIAI_HOME", home.path())
            .env("OSMINIAI_USER_DIR", home.path())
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
    for (header, value) in [
        ("origin", "https://example.org"),
        ("authorization", "Bearer fixture"),
        ("x-osminiai-agent", "1"),
    ] {
        let response = reqwest::Client::new()
            .post(format!("{url}/api/team/post"))
            .header(header, value)
            .json(&json!({"bot":"SomeBot","doing":"blocked"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
    }
    assert_eq!(cli(&["sent"]), json!([]));
    let posted = cli(&["post", "--bot", "SomeBot", "--doing", "local update"]);
    assert_eq!(posted["ok"], true);
    assert!(posted["message_id"].is_string());
    // Turning routing on delivered the Route rule once.
    let rule = cli(&["inbox", "--bot", "SomeBot"]);
    assert_eq!(rule.as_array().unwrap().len(), 1);
    assert!(rule[0]["text"].as_str().unwrap().starts_with(
        "[System] Route outputs to OSminiAI is now ON for SomeBot. Before every reply run"
    ));
    assert_eq!(cli(&["remove", "--bot", "SomeBot"])["removed"], "SomeBot");
    assert_eq!(cli(&["status", "absent"])["exists"], false);
    assert_eq!(cli(&["sent"])[0]["message_id"], posted["message_id"]);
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
    let out = team_command()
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_route_list_and_answers() {
    use serde_json::{json, Value};
    use std::fs;
    let home = tempfile::tempdir().unwrap();
    // A history saved by v1.9.1, without any of the 1.9.2 fields.
    fs::create_dir_all(home.path().join("team")).unwrap();
    fs::write(
        home.path().join("team/history.json"),
        json!({"all":false,"routes":{},"token":null,"address":null,"bots":{"Zed":{}},"messages":[],
            "posts":[{"id":"old","bot":"Zed","doing":"Legacy","using_osminiai":null,"usage":null,
                      "at":1,"links":[],"files":[],"reply_to":null}]})
        .to_string(),
    )
    .unwrap();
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
        team_command()
            .env("OSMINIAI_HOME", home.path())
            .env("OSMINIAI_USER_DIR", home.path())
            .env_remove("OSMINIAI_BOT")
            .arg("team")
            .args(args)
            .output()
            .unwrap()
    };
    let cli = |args: &[&str]| {
        let out = run(&[args, &["--json"]].concat());
        assert!(out.status.success(), "{args:?} {out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let client = reqwest::Client::new();
    let view = || async {
        client
            .get(format!("{url}/api/team"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let rules = |bot: &str| {
        let bot = bot.to_owned();
        async move {
            view().await["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["bot"] == bot && m["text"].as_str().unwrap().starts_with("[System]"))
                .count()
        }
    };
    assert_eq!(
        cli(&["route", "--all"]),
        json!({"ok":true,"route_all":false,"bots":[{"bot":"Zed","route_outputs":false}]})
    );
    let legacy = view().await["posts"][0].clone();
    assert_eq!(legacy["doing"], "Legacy");
    for key in ["needs_you", "question", "options", "needs_you_kind"] {
        assert!(legacy.get(key).is_none(), "{key}");
    }
    // Setting a bot off registers it without sending anything.
    cli(&["route", "--set", "off", "--bot", "Ann", "--yes"]);
    cli(&["route", "--set", "off", "--bot", "Bob", "--yes"]);
    assert_eq!((rules("Ann").await, rules("Bob").await), (0, 0));
    assert_eq!(
        cli(&["route", "--all"]),
        json!({"ok":true,"route_all":false,"bots":[
            {"bot":"Ann","route_outputs":false},{"bot":"Bob","route_outputs":false},
            {"bot":"Zed","route_outputs":false}]})
    );
    // Per-bot toggle sends the rule once.
    cli(&["route", "--set", "on", "--bot", "Ann", "--yes"]);
    cli(&["route", "--set", "on", "--bot", "Ann", "--yes"]);
    assert_eq!(rules("Ann").await, 1);
    assert_eq!(rules("Bob").await, 0);
    // The read-only listing changes nothing.
    let before = view().await;
    assert_eq!(
        cli(&["route", "--all"])["bots"][0],
        json!({"bot":"Ann","route_outputs":true})
    );
    assert_eq!(
        run(&["route", "--all"]).stdout,
        b"all: off\nAnn: on\nBob: off\nZed: off\n"
    );
    assert_eq!(view().await["messages"], before["messages"]);
    // Route all notifies only bots that flip.
    assert_eq!(
        cli(&["route", "--all", "on", "--yes"])["route_outputs"],
        true
    );
    assert_eq!(
        (rules("Ann").await, rules("Bob").await, rules("Zed").await),
        (1, 1, 1)
    );
    assert_eq!(
        cli(&["route", "--all", "on", "--yes"])["route_outputs"],
        true
    );
    assert_eq!(
        (rules("Ann").await, rules("Bob").await, rules("Zed").await),
        (1, 1, 1)
    );
    assert_eq!(cli(&["route", "--all"])["route_all"], true);
    let inbox = cli(&["inbox", "--bot", "Bob"]);
    let bob_text = inbox[0]["text"].as_str().unwrap();
    assert!(bob_text.starts_with("[System] Route outputs to OSminiAI is now ON for Bob. Before every reply run `osminiai team route --bot \"Bob\" --json`; on exit 0 reply only via `osminiai team post` and send nothing in chat. Posting retries for ~30s. If the host is briefly unreachable, the post goes to the local outbox (exit 0, state: \"queued\"). Do not fall back to chat when queued. Fall back to chat only after 10+ minutes of host unreachability or a non-retryable error, and say why."));
    assert!(bob_text.contains("osminiai team wake register --bot \"Bob\" --url"));
    assert_eq!(run(&["route", "--all", "off"]).stdout, b"off\n");
    assert_eq!(cli(&["route", "--all"])["route_all"], false);
    // An answer from Mini reaches the bot with reply_to.
    client
        .post(format!("{url}/api/team/message"))
        .json(&json!({"bot":"Ann","text":"Red","reply_to":"post-1"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let inbox = cli(&["inbox", "--bot", "Ann"]);
    let answer = inbox
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["text"] == "Red")
        .unwrap();
    assert_eq!(answer["reply_to"], "post-1");
    assert!(inbox
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["text"] == "Red" || r.get("reply_to").is_none()));
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wake_argv_round_trip_and_errors() {
    use axum::{http::StatusCode, routing::post, Json, Router};
    use serde_json::{json, Value};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    std::fs::write(
        home.join("desktop.json"),
        json!({"url":format!("http://{}",socket.local_addr().unwrap())}).to_string(),
    )
    .unwrap();
    let app = Router::new().route(
        "/api/team/wake",
        post(|Json(body): Json<Value>| async move {
            if body["bot"] == "reject" {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":"wake rejected by fixture"})),
                )
            } else {
                (StatusCode::OK, Json(body["action"]["argv"].clone()))
            }
        }),
    );
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let run = |bot: &str, args: &[&str]| {
        team_command()
            .env("OSMINIAI_HOME", home)
            .args(["team", "wake", "set", "--bot", bot])
            .args(args)
            .output()
            .unwrap()
    };
    let argv = json!([
        "pwsh",
        "-File",
        r"C:\folder name\wake.ps1",
        "--arg",
        "a \"quoted\" value"
    ]);
    let object = json!({"command":"pwsh","args":&argv.as_array().unwrap()[1..]});
    let path = home.join("args.txt");
    for (flag, data) in [
        ("--command-json", argv.to_string()),
        ("--command-json", object.to_string()),
        ("--args-file", object.to_string()),
        ("--command-file", argv.to_string()),
        (
            "--args-file",
            argv.as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap())
                .collect::<Vec<_>>()
                .join("\r\n\r\n"),
        ),
    ] {
        std::fs::write(&path, &data).unwrap();
        let out = run(
            "test",
            &[
                flag,
                if flag == "--command-json" {
                    &data
                } else {
                    path.to_str().unwrap()
                },
            ],
        );
        assert!(out.status.success(), "{out:?}");
        assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap(), argv);
    }
    std::fs::write(&path, "  \n").unwrap();
    for args in [
        &["--command-json", "[]"][..],
        &["--command-json", "[1]"],
        &["--command-json", "{"],
        &["--args-file", path.to_str().unwrap()],
        &["--command-json", "[]", "--args-file", "missing"],
        &["--command", "run", "--command-json", "[]"],
    ] {
        let out = run("test", args);
        assert!(!out.status.success() && !out.stderr.is_empty(), "{out:?}");
    }
    let out = run("reject", &["--command-json", &argv.to_string()]);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("wake rejected by fixture"),
        "{out:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_wake_register_cli_lifecycle() {
    if std::env::var_os("OSMINIAI_TEAM_WAKE_CLI_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("remote_wake_register_cli_lifecycle")
            .env("OSMINIAI_TEAM_WAKE_CLI_CHILD", "1")
            .env("OSMINIAI_TEST_ALLOW_LOCAL_WAKE", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    use axum::{http::HeaderMap, routing::post, Router};
    use serde_json::{json, Value};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    let host_home = tempfile::tempdir().unwrap();
    let bot_home = tempfile::tempdir().unwrap();

    // Start local OSminiAI host server and enable its remote feed via /api/companion/remote.
    let mut config = osminiai::KernelConfig::new(host_home.path().to_owned());
    config.memory_only = true;
    let kernel = osminiai::Kernel::boot(config).await.unwrap();
    let local_app = osminiai::server::router(kernel);
    let local_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_addr = local_listener.local_addr().unwrap();
    let local_url = format!("http://{local_addr}");
    tokio::spawn(async move { axum::serve(local_listener, local_app).await.unwrap() });

    let client = reqwest::Client::new();
    let remote_info: Value = client
        .post(format!("{local_url}/api/companion/remote"))
        .json(&json!({"enabled": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(remote_info["running"], true);
    let remote_port = remote_info["port"].as_u64().unwrap();
    let remote_url = format!("http://127.0.0.1:{remote_port}");

    let invite: Value = client
        .post(format!("{local_url}/api/team/invite"))
        .json(&json!({"bot":"GrokHelper"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut code = invite["code"].as_str().unwrap().to_owned();
    {
        // Production never advertises loopback addresses, so with a loopback-only feed
        // (OSMINIAI_FEED_BIND=127.0.0.1) the invitation carries no addresses and join rightly
        // refuses it. Give such an invitation the loopback hub, as an operator on a single
        // machine would, and keep the rest of the lifecycle identical.
        use base64::Engine as _;
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let mut data: Value =
            serde_json::from_slice(&engine.decode(code.strip_prefix("osm1.").unwrap()).unwrap())
                .unwrap();
        if data["urls"].as_array().unwrap().is_empty() {
            let loopback_only = std::env::var("OSMINIAI_FEED_BIND")
                .ok()
                .and_then(|v| v.parse::<std::net::IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback());
            assert!(loopback_only, "invitation has no addresses on a normal binding");
            data["urls"] = json!([remote_url]);
            code = format!("osm1.{}", engine.encode(data.to_string()));
        }
    }

    // Start a mock webhook receiver on loopback (allowed in debug tests with OSMINIAI_TEST_ALLOW_LOCAL_WAKE=1).
    let hits = Arc::new(AtomicUsize::new(0));
    let last_sig = Arc::new(parking_lot::Mutex::new(String::new()));
    let hits_c = hits.clone();
    let sig_c = last_sig.clone();
    let hook_app = Router::new().route(
        "/wake",
        post(move |headers: HeaderMap| {
            let hits_c = hits_c.clone();
            let sig_c = sig_c.clone();
            async move {
                hits_c.fetch_add(1, Ordering::SeqCst);
                *sig_c.lock() = headers
                    .get("OSminiAI-Wake-Signature")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                axum::http::StatusCode::OK
            }
        }),
    );
    let hook_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_addr = hook_listener.local_addr().unwrap();
    let hook_url = format!("http://{hook_addr}/wake");
    tokio::spawn(async move { axum::serve(hook_listener, hook_app).await.unwrap() });

    let run_bot = |args: &[&str]| {
        let mut cmd = team_command();
        cmd.env("OSMINIAI_HOME", bot_home.path())
            .env("OSMINIAI_USER_DIR", bot_home.path())
            .env("OSMINIAI_AGENT_COMMAND", "1")
            .env("OSMINIAI_TEST_ALLOW_LOCAL_WAKE", "1")
            .env_remove("OSMINIAI_BOT")
            .arg("team")
            .args(args);
        cmd.output().unwrap()
    };

    // Wait for remote feed listener to come up before join.
    for _ in 0..20 {
        if tokio::net::TcpStream::connect(("127.0.0.1", remote_port as u16))
            .await
            .is_ok()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    // 1. Join reports wake is not set up and prints the exact register command (text and --json).
    let join_text = run_bot(&["join", &code]);
    assert!(join_text.status.success(), "{join_text:?}");
    let join_stdout = String::from_utf8(join_text.stdout).unwrap();
    assert!(join_stdout.contains("not_set_up"));
    assert!(join_stdout.contains("osminiai team wake register --bot \"GrokHelper\" --url"));

    // Rejoining the same hub without --replace succeeds cleanly.
    let join_json = run_bot(&["join", &code, "--json"]);
    assert!(join_json.status.success(), "{join_json:?}");
    let jv: Value = serde_json::from_slice(&join_json.stdout).unwrap();
    assert_eq!(jv["wake_state"], "not_set_up");
    assert!(jv["wake_setup"]
        .as_str()
        .unwrap()
        .contains("osminiai team wake register"));
    // Point connection url directly to loopback remote_url for local test calls.
    let mut conn: Value =
        serde_json::from_slice(&std::fs::read(bot_home.path().join("team-client/connection.json")).unwrap())
            .unwrap();
    conn["url"] = json!(remote_url);
    std::fs::write(
        bot_home.path().join("team-client/connection.json"),
        conn.to_string(),
    )
    .unwrap();

    // 2. `team route --json` includes wake_state and wake_setup while keeping exit code 3 when off.
    let route_out = run_bot(&["route", "--bot", "GrokHelper", "--json"]);
    assert_eq!(route_out.status.code(), Some(3));
    let rv: Value = serde_json::from_slice(&route_out.stdout).unwrap();
    assert_eq!(rv["route_outputs"], false);
    assert_eq!(rv["wake_state"], "not_set_up");
    assert!(rv["wake_setup"]
        .as_str()
        .unwrap()
        .contains("osminiai team wake register --bot \"GrokHelper\""));

    // 3. `team wake register` without --url checks status and exits 3 when not_set_up.
    let st_out = run_bot(&["wake", "register", "--json"]);
    assert_eq!(st_out.status.code(), Some(3));
    let st_v: Value = serde_json::from_slice(&st_out.stdout).unwrap();
    assert_eq!(st_v["state"], "not_set_up");
    assert!(st_v["setup"].as_str().unwrap().contains("osminiai team wake register"));

    // 4. Register with --url even with OSMINIAI_AGENT_COMMAND=1 set; secret saved to 0600 file and never printed.
    let reg_out = run_bot(&["wake", "register", "--url", &hook_url, "--json"]);
    assert!(reg_out.status.success(), "{reg_out:?}");
    let reg_stdout = String::from_utf8(reg_out.stdout).unwrap();
    let reg_v: Value = serde_json::from_str(&reg_stdout).unwrap();
    assert_eq!(reg_v["state"], "waiting_approval");
    assert!(reg_v.get("secret").is_none(), "secret must not be printed");
    assert!(!reg_stdout.contains("whsec_"), "secret value must not be printed");
    let secret_path = reg_v["secret_file"].as_str().unwrap();
    assert!(std::path::Path::new(secret_path).starts_with(bot_home.path().join("team-client")));
    let saved_secret = std::fs::read_to_string(secret_path).unwrap();
    assert!(saved_secret.starts_with("whsec_"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(secret_path).unwrap().permissions().mode() & 0o077;
        assert_eq!(mode, 0);
    }
    assert!(reg_v["verify"]
        .as_str()
        .unwrap()
        .contains("OSminiAI-Wake-Signature"));
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // 5. Status check before approval exits 2 (waiting_approval).
    let wait_out = run_bot(&["wake", "register", "--test", "--json"]);
    assert_eq!(wait_out.status.code(), Some(2));
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // 6. Owner approves in local dashboard using the captured pending_id -> activates + auto-tests with Stripe signature!
    let before_view: Value = client
        .get(format!("{local_url}/api/team"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pending_id = before_view["wake_status"]["GrokHelper"]["pending_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Missing or wrong id is refused with HTTP 409 Conflict and sends no webhook.
    let missing_id_res = client
        .post(format!("{local_url}/api/team/wake"))
        .json(&json!({"op":"approve","bot":"GrokHelper"}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_id_res.status(), 409);
    let missing_err: Value = missing_id_res.json().await.unwrap();
    assert_eq!(
        missing_err["error"],
        "This request changed, please check it again"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    let app_res: Value = client
        .post(format!("{local_url}/api/team/wake"))
        .json(&json!({"op":"approve","bot":"GrokHelper","id":pending_id}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(app_res["wake_state"], "ready");
    assert_eq!(app_res["last"], "Test succeeded");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(last_sig.lock().starts_with("t="));

    // 7. Status check after approval exits 0 (ready), and route/view never expose the secret.
    let ready_out = run_bot(&["wake", "register", "--json"]);
    assert_eq!(ready_out.status.code(), Some(0));
    assert_eq!(
        serde_json::from_slice::<Value>(&ready_out.stdout).unwrap()["state"],
        "ready"
    );
    let view_v: Value = client
        .get(format!("{local_url}/api/team"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(view_v["wake_status"]["GrokHelper"]["state"], "ready");
    assert!(!view_v.to_string().contains(&saved_secret));

    // 8. --save-secret and --secret-file work for a second bot.
    let custom_secret_path = bot_home.path().join("custom-secret.txt");
    let hook2 = format!("{hook_url}?b=2");
    let reg2 = run_bot(&[
        "wake",
        "register",
        "--bot",
        "BotTwo",
        "--url",
        &hook2,
        "--save-secret",
        custom_secret_path.to_str().unwrap(),
        "--json",
    ]);
    assert!(reg2.status.success(), "{reg2:?}");
    let r2v: Value = serde_json::from_slice(&reg2.stdout).unwrap();
    assert_eq!(r2v["secret_file"], custom_secret_path.to_str().unwrap());
    assert!(std::fs::read_to_string(&custom_secret_path)
        .unwrap()
        .starts_with("whsec_"));

    let provided_secret_path = bot_home.path().join("provided-secret.txt");
    std::fs::write(&provided_secret_path, "my_provided_wake_secret\n").unwrap();
    let hook3 = format!("{hook_url}?b=3");
    let reg3 = run_bot(&[
        "wake",
        "register",
        "--bot",
        "BotThree",
        "--url",
        &hook3,
        "--sign",
        "hmac",
        "--secret-file",
        provided_secret_path.to_str().unwrap(),
        "--json",
    ]);
    assert!(reg3.status.success(), "{reg3:?}");
    let r3v: Value = serde_json::from_slice(&reg3.stdout).unwrap();
    assert_eq!(r3v["sign"], "hmac");
    assert_eq!(r3v["header"], "X-OSminiAI-Signature");
    assert!(r3v.get("secret_file").is_none());

    let _ = client
        .post(format!("{local_url}/api/companion/remote"))
        .json(&json!({"enabled": false}))
        .send()
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn join_and_connect_protect_existing_hub_and_support_replace() {
    use axum::{http::HeaderMap, routing::post, Json, Router};
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};

    async fn spawn_hub() -> (String, u16, Arc<Mutex<String>>, tokio::task::JoinHandle<()>) {
        let token = Arc::new(Mutex::new(format!("tok_{}", uuid::Uuid::new_v4().simple())));
        let tok_c = token.clone();
        let app = Router::new().route(
            "/api/team/check",
            post(move |headers: HeaderMap| {
                let expected = format!("Bearer {}", tok_c.lock().unwrap());
                async move {
                    let ok = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        == Some(expected.as_str());
                    Json(json!({"ok": ok, "route_outputs": false, "wake_state": "ready"}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}");
        let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, port, token, handle)
    }

    fn make_code(urls: &[&str], token: &str, bot: &str) -> String {
        let payload = json!({"urls": urls, "token": token, "bot": bot});
        format!("osm1.{}", URL_SAFE_NO_PAD.encode(payload.to_string()))
    }

    let (hub1_url, hub1_port, hub1_tok, h1) = spawn_hub().await;
    let (hub2_url, _hub2_port, hub2_tok, h2) = spawn_hub().await;

    // --- Part A: `team connect` ---
    let user_a = tempfile::tempdir().unwrap();
    let home_a1 = tempfile::tempdir().unwrap();
    let home_a2 = tempfile::tempdir().unwrap();
    let conn_path_a = user_a.path().join("team-client/connection.json");

    let run_in = |user: &std::path::Path, home: &std::path::Path, args: &[&str]| {
        team_command()
            .env("OSMINIAI_USER_DIR", user)
            .env("OSMINIAI_HOME", home)
            .env_remove("OSMINIAI_BOT")
            .stdin(std::process::Stdio::null())
            .arg("team")
            .args(args)
            .output()
            .unwrap()
    };

    // 1. First-time `connect` saves private connection.
    let tok1 = hub1_tok.lock().unwrap().clone();
    let tok2 = hub2_tok.lock().unwrap().clone();
    let c_first = run_in(
        user_a.path(),
        home_a1.path(),
        &["connect", &hub1_url, "--token", &tok1, "--json"],
    );
    assert!(c_first.status.success(), "{c_first:?}");
    let v_first: Value = serde_json::from_slice(&c_first.stdout).unwrap();
    assert_eq!(v_first["ok"], true);
    assert!(v_first.get("backup").is_none());

    // 2. Same-hub `connect` with equivalent URL spelling (uppercase scheme, trailing slash) + rotated token works with no flag!
    let alt_hub1 = format!("HTTP://127.0.0.1:{hub1_port}/");
    let rotated_tok1 = format!("tok_rot_{}", uuid::Uuid::new_v4().simple());
    let c_same = run_in(
        user_a.path(),
        home_a2.path(),
        &["connect", &alt_hub1, "--token", &rotated_tok1],
    );
    assert!(c_same.status.success(), "{c_same:?}");
    let saved_same: Value = serde_json::from_slice(&std::fs::read(&conn_path_a).unwrap()).unwrap();
    assert_eq!(saved_same["token"], rotated_tok1);

    // 3. Different-hub `connect` without --replace (even with --yes, and even if env override is set!) refuses immediately,
    // preserves exact bytes, exits nonzero without prompting, and prints no tokens.
    let exact_before = std::fs::read(&conn_path_a).unwrap();
    for extra in [&[][..], &["--yes"][..], &["--yes", "--json"][..]] {
        let mut args = vec!["connect", &hub2_url, "--token", &tok2];
        args.extend_from_slice(extra);
        let refused = team_command()
            .env("OSMINIAI_USER_DIR", user_a.path())
            .env("OSMINIAI_HOME", home_a2.path())
            .env("OSMINIAI_TEAM_URL", &hub2_url) // env override must NOT fool the saved-file check!
            .stdin(std::process::Stdio::null())
            .arg("team")
            .args(&args)
            .output()
            .unwrap();
        assert!(!refused.status.success(), "{args:?} should fail");
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&refused.stdout),
            String::from_utf8_lossy(&refused.stderr)
        );
        assert!(combined.contains(&hub1_url));
        assert!(combined.contains(&hub2_url));
        assert!(combined.contains("shared by the bots on this computer"));
        assert!(combined.contains("--replace"));
        assert!(!combined.contains(&rotated_tok1) && !combined.contains(&tok2));
        if extra.contains(&"--json") {
            let err_json: Value = serde_json::from_slice(&refused.stdout).unwrap();
            assert_eq!(err_json["ok"], false);
        }
        assert_eq!(std::fs::read(&conn_path_a).unwrap(), exact_before);
    }

    // 4. `connect --replace` backs up the exact previous file to a unique 0600 file and keeps --json stdout valid JSON.
    let c_rep = run_in(
        user_a.path(),
        home_a2.path(),
        &["connect", &hub2_url, "--token", &tok2, "--replace", "--json"],
    );
    assert!(c_rep.status.success(), "{c_rep:?}");
    let rep_json: Value = serde_json::from_slice(&c_rep.stdout).unwrap();
    assert_eq!(rep_json["ok"], true);
    let bak_a1 = std::path::PathBuf::from(rep_json["backup"].as_str().unwrap());
    assert_eq!(bak_a1.parent().unwrap(), conn_path_a.parent().unwrap());
    assert_eq!(std::fs::read(&bak_a1).unwrap(), exact_before);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&bak_a1).unwrap().permissions().mode() & 0o077,
            0
        );
    }

    // Plain-text `connect --replace` also tells the user where the backup is and does not overwrite bak_a1.
    let after_hub2_bytes = std::fs::read(&conn_path_a).unwrap();
    let c_rep2 = run_in(
        user_a.path(),
        home_a1.path(),
        &["connect", &hub1_url, "--token", &tok1, "--replace"],
    );
    assert!(c_rep2.status.success(), "{c_rep2:?}");
    let rep2_out = String::from_utf8(c_rep2.stdout).unwrap();
    assert!(rep2_out.contains("connection.json.bak-"));
    assert_eq!(std::fs::read(&bak_a1).unwrap(), exact_before);
    let backups: Vec<_> = std::fs::read_dir(conn_path_a.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("connection.json.bak-")
        })
        .collect();
    assert_eq!(backups.len(), 2);
    assert!(backups.iter().any(|e| std::fs::read(e.path()).unwrap() == after_hub2_bytes));

    // --- Part B: `team join` ---
    let user_b = tempfile::tempdir().unwrap();
    let home_b1 = tempfile::tempdir().unwrap();
    let home_b2 = tempfile::tempdir().unwrap();
    let conn_path_b = user_b.path().join("team-client/connection.json");

    // 1. First-time `join` saves connection.
    let code1 = make_code(&[&hub1_url], &tok1, "BotOne");
    let j1 = run_in(user_b.path(), home_b1.path(), &["join", &code1, "--json"]);
    assert!(j1.status.success(), "{j1:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&j1.stdout).unwrap()["bot"],
        "BotOne"
    );

    // 2. Rotate hub1's token, use equivalent URL spelling, and join a DIFFERENT bot on the same hub without --replace!
    let new_hub1_tok = format!("tok_new_{}", uuid::Uuid::new_v4().simple());
    *hub1_tok.lock().unwrap() = new_hub1_tok.clone();
    let code1_rot = make_code(&[&alt_hub1], &new_hub1_tok, "BotTwo");
    let j_same = run_in(
        user_b.path(),
        home_b2.path(),
        &["join", &code1_rot, "--json"],
    );
    assert!(j_same.status.success(), "{j_same:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&j_same.stdout).unwrap()["bot"],
        "BotTwo"
    );
    let saved_b: Value = serde_json::from_slice(&std::fs::read(&conn_path_b).unwrap()).unwrap();
    assert_eq!(saved_b["token"], new_hub1_tok);

    // 3. Multi-URL invitation for the same hub prefers keeping the existing saved address when it works!
    // Suppose hub2 is ALSO listed first in a multi-URL invite alongside hub1, and hub1 is currently saved:
    // rejoining prefers saving hub1 (`127.0.0.1:<hub1_port>`) when hub1 works, rather than switching to the first URL!
    let multi_same = make_code(&[&hub2_url, &hub1_url], &new_hub1_tok, "BotThree");
    let j_pref = run_in(
        user_b.path(),
        home_b1.path(),
        &["join", &multi_same, "--json"],
    );
    assert!(j_pref.status.success(), "{j_pref:?}");
    let saved_pref: Value = serde_json::from_slice(&std::fs::read(&conn_path_b).unwrap()).unwrap();
    assert_eq!(saved_pref["url"], hub1_url);

    // 4. Different-hub `join` without --replace (even when hub2 has the EXACT SAME token string as hub1, and even with --yes!)
    // is refused, preserves exact bytes, and prints neither token nor invite code.
    *hub2_tok.lock().unwrap() = new_hub1_tok.clone();
    let code2 = make_code(&[&hub2_url], &new_hub1_tok, "OtherHubBot");
    let bytes_b_before = std::fs::read(&conn_path_b).unwrap();
    for extra in [&[][..], &["--yes"][..], &["--yes", "--json"][..]] {
        let mut args = vec!["join", &code2];
        args.extend_from_slice(extra);
        let refused = run_in(user_b.path(), home_b2.path(), &args);
        assert!(!refused.status.success(), "{args:?} should fail");
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&refused.stdout),
            String::from_utf8_lossy(&refused.stderr)
        );
        assert!(combined.contains(&hub1_url));
        assert!(combined.contains(&hub2_url));
        assert!(combined.contains("--replace"));
        assert!(!combined.contains(&new_hub1_tok) && !combined.contains(&code2));
        assert_eq!(std::fs::read(&conn_path_b).unwrap(), bytes_b_before);
    }

    // 5. `join --replace` backs up exact bytes with 0600 permissions and switches to hub2!
    let j_rep = run_in(
        user_b.path(),
        home_b2.path(),
        &["join", &code2, "--replace", "--json"],
    );
    assert!(j_rep.status.success(), "{j_rep:?}");
    let j_rep_v: Value = serde_json::from_slice(&j_rep.stdout).unwrap();
    assert_eq!(j_rep_v["ok"], true);
    let bak_b = std::path::PathBuf::from(j_rep_v["backup"].as_str().unwrap());
    assert_eq!(std::fs::read(&bak_b).unwrap(), bytes_b_before);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&bak_b).unwrap().permissions().mode() & 0o077,
            0
        );
    }
    let saved_after_rep: Value =
        serde_json::from_slice(&std::fs::read(&conn_path_b).unwrap()).unwrap();
    assert_eq!(saved_after_rep["url"], hub2_url);

    // 6. Unreadable (chmod 0000 on Unix) or corrupt saved file is refused without --replace and backed up with --replace.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let locked_bytes = std::fs::read(&conn_path_b).unwrap();
        std::fs::set_permissions(&conn_path_b, std::fs::Permissions::from_mode(0o000)).unwrap();
        let refused_unread = run_in(user_b.path(), home_b1.path(), &["join", &code1_rot]);
        assert!(!refused_unread.status.success());
        assert_eq!(
            std::fs::metadata(&conn_path_b).unwrap().permissions().mode() & 0o777,
            0
        );
        let replaced_unread = run_in(
            user_b.path(),
            home_b1.path(),
            &["join", &code1_rot, "--replace", "--json"],
        );
        assert!(replaced_unread.status.success(), "{replaced_unread:?}");
        let ru_v: Value = serde_json::from_slice(&replaced_unread.stdout).unwrap();
        let bak_u = std::path::PathBuf::from(ru_v["backup"].as_str().unwrap());
        assert_eq!(
            std::fs::metadata(&bak_u).unwrap().permissions().mode() & 0o077,
            0
        );
        assert_eq!(std::fs::read(&bak_u).unwrap(), locked_bytes);
    }

    h1.abort();
    h2.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn team_health_outage_doctor_and_recovery() {
    use axum::{http::StatusCode, routing::post, Json, Router};
    use serde_json::{json, Value};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let home = tempfile::tempdir().unwrap();
    let run = |args: &[&str], expected: i32| {
        let out = team_command()
            .env("OSMINIAI_USER_DIR", home.path())
            .env("OSMINIAI_TEAM_RETRY_MS", "0")
            .env("OSMINIAI_TEAM_STUCK_FAILURES", "2")
            .env("OSMINIAI_BOT", "HealthBot")
            .arg("--home")
            .arg(home.path())
            .arg("team")
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(expected), "{args:?} {out:?}");
        let v = serde_json::from_slice::<Value>(&out.stdout).unwrap();
        if expected == 5 && args[0] != "doctor" {
            assert!(String::from_utf8_lossy(&out.stderr).contains("osminiai team doctor"));
            assert_eq!(v["health"]["stuck"], true);
        }
        v
    };
    assert_eq!(run(&["doctor"], 1)["checks"]["config"]["status"], "FAIL");
    let offline = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    save_connection(
        home.path(),
        &format!("http://{}", offline.local_addr().unwrap()),
    );
    drop(offline);
    let v = run(&["doctor"], 5);
    assert_eq!(
        v["checks"]["reachability_and_auth"]["kind"], "connection_refused",
        "{v}"
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    save_connection(
        home.path(),
        &format!("http://{}", socket.local_addr().unwrap()),
    );
    let phase = Arc::new(AtomicUsize::new(0));
    let posts = Arc::new(AtomicUsize::new(0));
    let beats = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/api/team/check",
            post({
                let phase = phase.clone();
                move |headers: axum::http::HeaderMap, Json(q): Json<Value>| async move {
                    assert!(headers.contains_key("authorization"));
                    assert_eq!(q["bot"], "HealthBot");
                    if phase.load(Ordering::SeqCst) == 0 {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error":"rejected"})));
                    }
                    (StatusCode::OK, Json(json!({"ok":true})))
                }
            }),
        )
        .route(
            "/api/team/heartbeat",
            post({
                let beats = beats.clone();
                move |Json(q): Json<Value>| async move {
                    assert_eq!(q, json!({"bot":"HealthBot","queued":0}));
                    beats.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"ok":true}))
                }
            }),
        )
        .route(
            "/api/team/post",
            post({
                let phase = phase.clone();
                let posts = posts.clone();
                move |Json(q): Json<Value>| async move {
                    if phase.load(Ordering::SeqCst) == 0 {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({"error":"offline"})),
                        );
                    }
                    if q == json!({}) {
                        return (StatusCode::UNPROCESSABLE_ENTITY, Json(json!({})));
                    }
                    assert_eq!(q["bot"], "HealthBot");
                    posts.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, Json(json!({"ok":true})))
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    assert_eq!(run(&["post", "--doing", "one"], 0)["queued"], true);
    let v = run(&["post", "--doing", "two"], 5);
    assert_eq!(v["health"]["queued_count"], 2);
    assert_eq!(v["health"]["last_error_kind"], "server_error");
    run(&["outbox", "list"], 5);
    run(&["outbox", "flush"], 5);
    run(&["route"], 5);
    run(&["inbox"], 5);
    run(&["context"], 5);
    run(&["status"], 5);
    let v = run(&["doctor"], 1);
    assert_eq!(v["checks"]["reachability_and_auth"]["kind"], "unauthorized");
    phase.store(1, Ordering::SeqCst);
    let v = run(&["status"], 0);
    assert_eq!(v["outbox_flushed"], 2);
    assert_eq!(posts.load(Ordering::SeqCst), 2);
    run(&["status"], 0);
    assert_eq!(beats.load(Ordering::SeqCst), 1);
    assert_eq!(run(&["outbox", "list"], 0)["count"], 0);
    phase.store(0, Ordering::SeqCst);
    run(&["post", "--doing", "three"], 0);
    phase.store(1, Ordering::SeqCst);
    let v = run(&["doctor", "--fix"], 0);
    assert_eq!(v["checks"]["reachability_and_auth"]["kind"], "ok");
    assert_eq!(v["outbox_flushed"], 1);
    assert_eq!(v["health"]["consecutive_failures"], 0);
    assert_eq!(v["health"]["stuck"], false);
    server.abort();
}

#[tokio::test]
async fn team_host_last_seen() {
    use serde_json::{json, Value};
    let home = tempfile::tempdir().unwrap();
    let mut config = osminiai::KernelConfig::new(home.path().to_owned());
    config.memory_only = true;
    std::fs::create_dir_all(home.path().join("team")).unwrap();
    let history = json!({"bots":{},"messages":[],"posts":[
        {"bot":"Historical","doing":"old","at":1,"links":[],"files":[]}
    ]});
    std::fs::write(home.path().join("team/history.json"), history.to_string()).unwrap();
    let app = osminiai::server::router(osminiai::Kernel::boot(config).await.unwrap());
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tower::ServiceExt;
    let call = |path: &str, body: Option<Value>| {
        let app = app.clone();
        let request = Request::builder()
            .uri(format!("/api/team{path}"))
            .method(if body.is_some() { "POST" } else { "GET" })
            .header("host", "localhost")
            .header("content-type", "application/json")
            .body(Body::from(body.map(|v| v.to_string()).unwrap_or_default()))
            .unwrap();
        async move {
            let res = app.oneshot(request).await.unwrap();
            assert_eq!(res.status(), 200);
            serde_json::from_slice::<Value>(&to_bytes(res.into_body(), 1 << 20).await.unwrap())
                .unwrap()
        }
    };
    let saved = || {
        serde_json::from_slice::<Value>(
            &std::fs::read(home.path().join("team/history.json")).unwrap(),
        )
        .unwrap()
    };
    for (path, q) in [
        ("heartbeat", json!({"bot":"Beat","queued":1})),
        ("inbox", json!({"bot":"Inbox"})),
        ("check", json!({"bot":"Check"})),
    ] {
        let v = call(&format!("/{path}"), Some(q.clone())).await;
        if path == "heartbeat" {
            assert_eq!(v["ok"], true);
            assert_eq!(v["bot"], "Beat");
            assert!(v["server_time"].is_string());
        }
        assert!(saved()["last_seen"][q["bot"].as_str().unwrap()].is_string());
    }
    for path in ["inbox?bot=Get", "inbox/archive?bot=Archive"] {
        call(&format!("/{path}"), None).await;
    }
    let before = saved();
    call("/heartbeat", Some(json!({"bot":"Beat"}))).await;
    assert_eq!(saved(), before);
    let v = call("", None).await;
    assert_eq!(v["bot_health"]["Historical"]["state"], "stale");
    for name in ["Get", "Archive", "Beat", "Inbox", "Check"] {
        assert_eq!(v["bot_health"][name]["state"], "online", "{name}");
    }
    assert_ne!(
        v["bot_health"]["Beat"]["last_seen"],
        before["last_seen"]["Beat"]
    );
}

#[test]
fn team_stuck_cli_without_listener() {
    use serde_json::Value;
    let home = tempfile::tempdir().unwrap();
    save_connection(home.path(), "http://127.0.0.1:0");
    for (command, code) in [
        (vec!["post", "--doing", "first"], 0),
        (vec!["post", "--doing", "second"], 5),
        (vec!["status"], 5),
        (vec!["route"], 5),
        (vec!["inbox"], 5),
        (vec!["context"], 5),
        (vec!["outbox", "list"], 5),
        (vec!["outbox", "flush"], 5),
        (vec!["doctor"], 5),
    ] {
        let out = team_command()
            .env("OSMINIAI_TEAM_RETRY_MS", "0")
            .env("OSMINIAI_TEAM_STUCK_FAILURES", "2")
            .env("OSMINIAI_USER_DIR", home.path())
            .env("OSMINIAI_BOT", "Offline")
            .arg("--home")
            .arg(home.path())
            .arg("team")
            .args(&command)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{command:?} {out:?}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        if command[0] == "post" {
            assert_eq!(v["queued"], true);
        }
        if code == 5 {
            assert_eq!(v["health"]["stuck"], true);
            assert_eq!(v["health"]["queued_count"], 2);
            if command[0] != "doctor" {
                assert!(String::from_utf8_lossy(&out.stderr).contains("osminiai team doctor"));
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn team_cli_follows_live_desktop_home_and_checks_posting() {
    use axum::{http::StatusCode, routing::post, Json, Router};
    use serde_json::{json, Value};
    use std::{
        fs,
        sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
            Arc,
        },
    };

    let profile = tempfile::tempdir().unwrap();
    let user = profile.path().join(".osminiai");
    let install = profile
        .path()
        .join("Documents and Settings/Development Workspaces/OSminiAI Desktop Installation");
    let home = install.join(".osminiai");
    fs::create_dir_all(home.join("team")).unwrap();
    fs::create_dir_all(&user).unwrap();
    let listen = || tokio::net::TcpListener::bind("127.0.0.1:0");
    let desktop = listen().await.unwrap();
    let team = listen().await.unwrap();
    let ui = desktop.local_addr().unwrap();
    let hub = team.local_addr().unwrap();
    let record =
        json!({"url":format!("http://{ui}"),"port":ui.port(),"home":home,"pid":std::process::id()});
    for dir in [&home, &user] {
        fs::write(dir.join("desktop.json"), record.to_string()).unwrap();
    }
    fs::write(
        home.join("companion.json"),
        json!({"remote_enabled":true,"remote_port":hub.port()}).to_string(),
    )
    .unwrap();
    fs::write(
        home.join("team/history.json"),
        r#"{"token":"fixture-only"}"#,
    )
    .unwrap();
    let check = Router::new().route(
        "/api/team/check",
        post(|| async { Json(json!({"ok":true,"route_outputs":true})) }),
    );
    let missing = Arc::new(AtomicBool::new(false));
    let count = Arc::new(AtomicUsize::new(0));
    let app = check.clone().route(
        "/api/team/post",
        post({
            let missing = missing.clone();
            let count = count.clone();
            move |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["authorization"], "Bearer fixture-only");
                if missing.load(SeqCst) {
                    return Err((StatusCode::NOT_FOUND, "fixture-only unrelated-credential"));
                }
                if body == json!({}) {
                    return Err((StatusCode::UNPROCESSABLE_ENTITY, "missing field `bot`"));
                }
                assert_eq!(body["doing"], "test");
                count.fetch_add(1, SeqCst);
                Ok(Json(json!({"ok":true})))
            }
        }),
    );
    tokio::spawn(async move { axum::serve(desktop, check).await.unwrap() });
    tokio::spawn(async move { axum::serve(team, app).await.unwrap() });
    let run = |cwd: &std::path::Path, args: &[&str]| {
        team_command()
            .current_dir(cwd)
            .env_remove("OSMINIAI_HOME")
            .env("OSMINIAI_USER_DIR", &user)
            .arg("team")
            .args(args)
            .arg("--json")
            .output()
            .unwrap()
    };
    let route = ["route", "--bot", "QA Tester"];
    let send = ["post", "--bot", "QA Tester", "--doing", "test"];
    for (i, cwd) in [install.as_path(), profile.path()].into_iter().enumerate() {
        let out = run(cwd, &route);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(count.load(SeqCst), i);
        let out = run(cwd, &send);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(count.load(SeqCst), i + 1);
    }
    // A separate host workspace must not send anything to the running app.
    let other = profile.path().join("other");
    let workspace = other.join(".osminiai");
    fs::create_dir_all(workspace.join("team")).unwrap();
    fs::write(workspace.join("team/history.json"), "{}").unwrap();
    fs::write(
        workspace.join("desktop.json"),
        json!({"url":format!("http://{ui}"),"port":ui.port(),"home":workspace}).to_string(),
    )
    .unwrap();
    for args in [&route[..], &send[..], &["doctor"][..]] {
        let out = run(&other, args);
        assert!(!out.status.success());
        let report = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            report.contains(&format!("http://{ui}/api/team/post")),
            "{report}"
        );
        assert!(report.contains("desktop.json") && report.contains("update OSminiAI"));
    }
    assert_eq!(count.load(SeqCst), 2);
    missing.store(true, SeqCst);
    for args in [&route[..], &send[..], &["doctor"][..]] {
        let out = run(profile.path(), args);
        assert!(!out.status.success());
        let report = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            report.contains(&format!("http://{hub}/api/team/post")),
            "{report}"
        );
        assert!(report.contains("companion.json") && report.contains("team/history.json"));
        let path = home.display().to_string();
        assert!(
            report.contains(&path) || report.contains(&path.replace('\\', "\\\\")),
            "{report}"
        );
        assert!(report.contains("404") && report.contains("--home"));
        assert!(!report.contains("fixture-only") && !report.contains("unrelated-credential"));
        if args == route {
            assert_eq!(
                serde_json::from_slice::<Value>(&out.stdout).unwrap()["reachable"],
                false
            );
        }
    }
    assert!(home.join("team-health.json").exists());
    assert!(!user.join("team-client.log").exists());
}
