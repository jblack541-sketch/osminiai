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
 Json(json!({"ok":true,"message_id":"abc","duplicate":false,"time":"2026-01-01T00:00:00Z","route_outputs":false}))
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
    // Turning routing on delivered the Route rule once.
    let rule = cli(&["inbox", "--bot", "SomeBot"]);
    assert_eq!(rule.as_array().unwrap().len(), 1);
    assert!(rule[0]["text"].as_str().unwrap().starts_with(
        "[System] Route outputs to OSminiAI is now ON for SomeBot. Before every reply run"
    ));
    assert_eq!(cli(&["remove", "--bot", "SomeBot"])["removed"], "SomeBot");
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
    assert_eq!(
        inbox[0]["text"],
        "[System] Route outputs to OSminiAI is now ON for Bob. Before every reply run `osminiai team route --bot \"Bob\" --json`; on exit 0 reply only via `osminiai team post` and send nothing in chat. Posting retries for ~30s. If the host is briefly unreachable, the post goes to the local outbox (exit 0, state: \"queued\"). Do not fall back to chat when queued. Fall back to chat only after 10+ minutes of host unreachability or a non-retryable error, and say why."
    );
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
