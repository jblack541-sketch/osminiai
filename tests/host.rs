use osminiai::{
    host::{admin, Action, Mode},
    Kernel, KernelConfig, McpServer,
};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;

async fn setup(ask: bool) -> (TempDir, PathBuf, PathBuf, Kernel) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let project = temp.path().join("project");
    fs::create_dir(&project).unwrap();
    let mut config = KernelConfig::new(home.clone());
    config.memory_only = true;
    let k = Kernel::boot(config).await.unwrap();
    admin(
        &home,
        Action::Bind {
            alias: "test".into(),
            path: project.clone(),
            ask,
        },
    )
    .unwrap();
    (temp, home, project, k)
}
async fn call(k: &Kernel, name: &str, args: Value) -> Value {
    McpServer::new(k.clone()).handle_value(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})).await.unwrap()["result"].clone()
}
fn show(home: &Path) -> Value {
    admin(home, Action::Show).unwrap()
}
#[tokio::test]
async fn file_tools_and_safe_undo() {
    let (_t, h, p, k) = setup(false).await;
    let path = "mounts/test/sub/f";
    k.vfs_write("default", path, b"before").unwrap();
    k.vfs_append("default", path, b"after").unwrap();
    let id = show(&h)["checkpoints"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        k.vfs_list("default", "mounts/test/sub").unwrap()[0].path,
        path
    );
    assert_eq!(k.vfs_read("default", path).unwrap(), b"beforeafter");
    k.vfs_write("default", "mounts/test/new", b"keep").unwrap();
    let undo = admin(
        &h,
        Action::Undo {
            alias: "test".into(),
            id,
        },
    )
    .unwrap();
    let trash = Path::new(undo["trash"].as_str().unwrap());
    assert_eq!(fs::read(trash.join("sub/f")).unwrap(), b"beforeafter");
    assert_eq!(fs::read(trash.join("new")).unwrap(), b"keep");
    assert_eq!(fs::read(p.join("sub/f")).unwrap(), b"before");
    k.vfs_delete("default", path).unwrap();
    assert!(!p.join("sub/f").exists());
    assert_eq!(show(&h)["checkpoints"].as_array().unwrap().len(), 2);
}
#[tokio::test]
async fn deny_escapes_and_readonly() {
    let (t, h, p, k) = setup(false).await;
    k.mount_add(p.to_str().unwrap(), "ro", true).unwrap();
    for path in [
        "mounts/test",
        "mounts/test/../escape",
        "mounts/test//etc/file",
        "mounts/test/C:\\evil",
        "mounts/ro/new",
        "mounts/test/.git/config",
    ] {
        assert!(k.vfs_write("default", path, b"bad").is_err(), "{path}");
    }
    assert!(admin(
        &h,
        Action::Bind {
            alias: "home".into(),
            path: t.path().into(),
            ask: false
        }
    )
    .is_err());
    #[cfg(unix)]
    {
        for link in ["symlink", "dangling"] {
            std::os::unix::fs::symlink(
                if link == "symlink" {
                    h.clone()
                } else {
                    h.join("missing")
                },
                p.join(link),
            )
            .unwrap();
            assert!(k
                .vfs_write("default", &format!("mounts/test/{link}/a/b"), b"bad")
                .is_err());
        }
    }
}
#[tokio::test]
async fn approval_is_human_only_and_single_use() {
    let (_t, h, _p, k) = setup(true).await;
    let path = "mounts/test/file";
    assert!(k.vfs_write("default", path, b"first").is_err());
    let id = show(&h)["requests"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    for tool in ["host", "host_bind", "mount_add", "approvals_decide"] {
        assert_eq!(
            call(
                &k,
                tool,
                json!({"action":"set","program":"sh","mode":"allow","id":id,"decision":"allow"})
            )
            .await["isError"],
            true
        );
    }
    assert!(k.vfs_write("default", path, b"first").is_err());
    admin(
        &h,
        Action::Decide {
            id,
            decision: Mode::Allow,
        },
    )
    .unwrap();
    assert!(k.vfs_write("default", path, b"second").is_err());
    k.vfs_write("default", path, b"first").unwrap();
    assert!(k.vfs_write("default", path, b"first").is_err());
}
#[tokio::test]
async fn command_policy_and_presets() {
    let (_t, h, _p, k) = setup(false).await;
    assert!(k
        .native_run("default", "/tmp/echo", &[], None)
        .await
        .is_err());
    assert_eq!(
        call(&k, "native_start", json!({"program":"echo"})).await["isError"],
        true
    );
    let p = admin(
        &h,
        Action::Preset {
            preset: "dev".into(),
        },
    )
    .unwrap();
    for n in [
        "cargo", "pip", "npm", "uv", "python", "python3", "git", "node",
    ] {
        assert_eq!(p["commands"][n], "ask")
    }
    assert!(p["commands"]["sh"].is_null());
    let p = admin(
        &h,
        Action::Preset {
            preset: "shells".into(),
        },
    )
    .unwrap();
    for n in ["cmd", "pwsh", "powershell", "bash", "sh"] {
        if cfg!(windows) == matches!(n, "cmd" | "pwsh" | "powershell") {
            assert_eq!(p["commands"][n], "ask")
        } else {
            assert!(p["commands"][n].is_null())
        }
    }
    let shell = if cfg!(windows) { "cmd" } else { "sh" };
    admin(&h, Action::Set { program: shell.into(), mode: Mode::Deny }).unwrap();
    let p = admin(&h, Action::Preset { preset: "shells".into() }).unwrap();
    assert_eq!(p["commands"][shell], "deny");
    assert!(k.native_run("default", shell, &[], None).await.unwrap_err().to_string().contains("denied"));
    admin(
        &h,
        Action::Set {
            program: "echo".into(),
            mode: Mode::Deny,
        },
    )
    .unwrap();
    assert!(k
        .native_run("default", "echo", &[], None)
        .await
        .unwrap_err()
        .to_string()
        .contains("denied"));
}
#[tokio::test]
async fn git_checkpoint_preserves_index_and_head() {
    let (_t, h, p, k) = setup(false).await;
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(&p)
            .env_clear()
            .env("HOME", &h)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
    };
    let Ok(out) = git(&["init", "--template="]) else {
        return;
    };
    assert!(out.status.success());
    fs::write(p.join("tracked"), "staged").unwrap();
    assert!(git(&["add", "tracked"]).unwrap().status.success());
    fs::write(p.join("tracked"), "working").unwrap();
    fs::write(p.join(".gitignore"), "ignored").unwrap();
    fs::write(p.join("ignored"), "untouched").unwrap();
    let index = fs::read(p.join(".git/index")).unwrap();
    let head = fs::read(p.join(".git/HEAD")).unwrap();
    k.vfs_write("default", "mounts/test/tracked", b"new")
        .unwrap();
    let entry = show(&h)["checkpoints"][0].clone();
    assert_eq!(entry["root"], json!(p.canonicalize().unwrap()));
    let reference = entry["git"].as_str().unwrap();
    assert_eq!(
        git(&["show", &format!("{reference}:tracked")])
            .unwrap()
            .stdout,
        b"working"
    );
    assert!(!git(&["show", &format!("{reference}:ignored")])
        .unwrap()
        .status
        .success());
    admin(
        &h,
        Action::Undo {
            alias: "test".into(),
            id: entry["id"].as_str().unwrap().into(),
        },
    )
    .unwrap();
    assert_eq!(fs::read(p.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(p.join(".git/HEAD")).unwrap(), head);
    assert_eq!(fs::read(p.join("tracked")).unwrap(), b"working");
    assert_eq!(fs::read(p.join("ignored")).unwrap(), b"untouched");
}
#[tokio::test]
async fn admin_requires_local_human() {
    use axum::{body::Body, extract::ConnectInfo, http::Request};
    use tower::ServiceExt;
    let (_t, h, _p, k) = setup(false).await;
    let key = admin(&h, Action::Key).unwrap();
    let app = osminiai::server::router(k);
    for (ip, header, status) in [
        ("127.0.0.1:1", "", 200),
        ("192.0.2.1:1", "", 403),
        ("127.0.0.1:1", "x-osminiai-agent", 403),
        ("127.0.0.1:1", "user-agent", 403),
    ] {
        let mut req = Request::post("/api/host")
            .extension(ConnectInfo(ip.parse::<std::net::SocketAddr>().unwrap()))
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("x-host-key", key["dashboard_key"].as_str().unwrap())
            .header("content-type", "application/json");
        if !header.is_empty() {
            req = req.header(header, "OSminiAI-Agent");
        }
        assert_eq!(
            app.clone()
                .oneshot(req.body(Body::from(r#"{"action":"show"}"#)).unwrap())
                .await
                .unwrap()
                .status(),
            status
        );
    }
}

// The test binary doubles as a PATH-only fixture so no interpreter or package
// manager is required. The child of the background job would write a marker
// after its parent died if stop only killed the leader.
#[test]
fn process_fixture() {
    use std::io::{Read, Write};
    if std::env::var("OSMINIAI_FIXTURE").is_err() {
        return;
    }
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    if input == "tree" {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "process_fixture", "--nocapture"])
            .stdin(std::process::Stdio::null())
            .spawn()
            .unwrap();
        println!("tree started");
        std::io::stdout().flush().unwrap();
        child.wait().unwrap();
    } else if input.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(900));
        fs::write("survived", "unexpected").unwrap();
    } else {
        println!("{}{}", "a".repeat(300000), input);
        fs::write("input", input).unwrap();
    }
}
#[test]
fn mcp_process_lifecycle() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let temp = tempfile::tempdir().unwrap();
    let h = temp.path().join("home");
    let p = temp.path().join("project");
    fs::create_dir(&p).unwrap();
    let exe = temp
        .path()
        .join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    fs::hard_link(std::env::current_exe().unwrap(), &exe)
        .or_else(|_| fs::copy(std::env::current_exe().unwrap(), &exe).map(|_| ()))
        .unwrap();
    admin(
        &h,
        Action::Bind {
            alias: "project".into(),
            path: p.clone(),
            ask: false,
        },
    )
    .unwrap();
    admin(
        &h,
        Action::Set {
            program: "fixture".into(),
            mode: Mode::Ask,
        },
    )
    .unwrap();
    admin(
        &h,
        Action::Options {
            timeout_ms: Some(0),
            inherit_env: true,
            real_path: true,
        },
    )
    .unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .arg("--home")
        .arg(&h)
        .args(["--memory-only", "mcp"])
        .env("HOME", &h)
        .env("USERPROFILE", &h)
        .env("PATH", temp.path())
        .env("OSMINIAI_FIXTURE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap());
    let mut invoke = |name: &str, args: Value| {
        writeln!(server.stdin.as_mut().unwrap(),"{}",json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":name,"arguments":args}})).unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str::<Value>(text).unwrap_or(json!(text))
    };
    let run = json!({"program":"fixture","cwd":"mounts/project","stdin":"marker","args":["--exact","process_fixture","--nocapture"]});
    assert!(invoke("native_run", run.clone())
        .as_str()
        .unwrap()
        .contains("approval required"));
    let id = show(&h)["requests"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    admin(
        &h,
        Action::Decide {
            id,
            decision: Mode::Allow,
        },
    )
    .unwrap();
    let result = invoke("native_run", run.clone());
    assert_eq!(result["status"], 0, "{result}");
    assert_eq!(result["truncated"], true);
    assert!(result["stdout"].as_str().unwrap().contains("marker"));
    assert_eq!(fs::read(p.join("input")).unwrap(), b"marker");
    assert_eq!(show(&h)["checkpoints"].as_array().unwrap().len(), 1);
    admin(
        &h,
        Action::Set {
            program: "fixture".into(),
            mode: Mode::Allow,
        },
    )
    .unwrap();
    let mut tree = run;
    tree["stdin"] = json!("tree");
    tree["timeout_ms"] = json!(100);
    assert!(invoke("native_run", tree.clone())
        .as_str()
        .unwrap()
        .contains("timeout"));
    tree["timeout_ms"] = json!(0);
    for stop in [true, false] {
        let handle = invoke("native_start", tree.clone());
        assert!(handle["id"].is_string(), "{handle}");
        assert!(invoke("native_list", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .any(|j| j["id"] == handle["id"]));
        for _ in 0..100 {
            if invoke("native_log", handle.clone())["stdout"]
                .as_str()
                .unwrap()
                .contains("tree started")
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(invoke("native_log", handle.clone())["stdout"]
            .as_str()
            .unwrap()
            .contains("tree started"));
        if stop {
            invoke("native_stop", handle);
        }
    }
    server.stdin.take();
    assert!(server.wait().unwrap().success());
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert!(!p.join("survived").exists());
}

#[tokio::test]
async fn oversized_checkpoint_blocks_delete() {
    let (_t, h, p, k) = setup(false).await;
    let path = p.join("too-big");
    fs::File::create_new(&path)
        .unwrap()
        .set_len(32 * 1024 * 1024 + 1)
        .unwrap();
    assert!(matches!(
        k.vfs_delete("default", "mounts/test/too-big"),
        Err(osminiai::OsMiniError::Limit(_))
    ));
    assert!(path.exists());
    assert!(show(&h)["checkpoints"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn recorder_cannot_replace_policy() {
    let (_t, h, _, k) = setup(false).await;
    let before = fs::read(h.join("host.json")).unwrap();
    k.recorder().start();
    k.vfs_write("default", "notes", b"test").unwrap();
    k.recorder().stop();
    for tool in ["recorder_export", "recorder_save"] {
        let res = call(
            &k,
            tool,
            json!({"name":"recording","path":h.join("host.json")}),
        )
        .await;
        assert_eq!(res["isError"], true);
    }
    assert_eq!(fs::read(h.join("host.json")).unwrap(), before);
}

#[tokio::test]
async fn agent_http_cannot_authorize_even_with_key() {
    let (_t, h, _, k) = setup(false).await;
    let key = admin(&h, Action::Key).unwrap();
    let app = osminiai::server::router(k.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let response = k
        .http_fetch(
            "default",
            osminiai::http_tool::HttpRequest {
                method: "POST".into(),
                url: format!("http://{addr}/api/host"),
                headers: [
                    ("Origin".into(), format!("http://{addr}")),
                    ("User-Agent".into(), "browser".into()),
                    ("Content-Type".into(), "application/json".into()),
                    (
                        "X-Host-Key".into(),
                        key["dashboard_key"].as_str().unwrap().into(),
                    ),
                ]
                .into(),
                body: Some(json!({"action":"set","program":"sh","mode":"allow"}).to_string()),
                extract_text: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(response.status, 403);
    assert!(show(&h)["policy"]["commands"]["sh"].is_null());
    server.abort();
}

#[tokio::test]
async fn session_capabilities_apply_to_project_and_handles() {
    let (_t, h, _, k) = setup(false).await;
    k.ensure_session("viewer", osminiai::Capabilities::read_only())
        .unwrap();
    assert!(k.vfs_write("viewer", "mounts/test/file", b"test").is_err());
    for tool in ["native_start", "native_log", "native_stop", "native_list"] {
        let res = call(&k, tool, json!({"session":"viewer","program":"echo"})).await;
        assert_eq!(res["isError"], true);
    }
    admin(
        &h,
        Action::Set {
            program: "echo".into(),
            mode: Mode::Allow,
        },
    )
    .unwrap();
    for cwd in [
        "/tmp",
        "mounts/test/../../outside",
        "mounts/test/C:\\bad",
        "mounts/ro",
    ] {
        let res = call(&k, "native_run", json!({"program":"echo","cwd":cwd})).await;
        assert_eq!(res["isError"], true);
    }
}

#[tokio::test]
async fn login_cookie_survives_browser_close_and_mcp_eof() {
    use osminiai::adapters::{BrowserAdapter, HeadlessAdapter};
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    if BrowserAdapter.discover(&Default::default()).binary.is_none() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    admin(home.path(), Action::KeepLogin { session: "default".into() }).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let app = axum::Router::new().route("/", axum::routing::get(|| async { "cookie test" }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let interact = |expression: &str| json!({
        "name":"headless_browser_interact",
        "arguments":{"steps":[
            {"action":"navigate","url":url,"wait_until":"load"},
            {"action":"eval_js","expression":expression}
        ]}
    });
    // A new value before EOF ensures the second restart tests a separate flush.
    for calls in [
        vec![
            interact("document.cookie='login=first; Max-Age=600'"),
            json!({"name":"headless_browser_close","arguments":{}}),
            interact("if(document.cookie!=='login=first') throw Error('lost on close'); document.cookie='login=second; Max-Age=600'"),
        ],
        vec![interact("if(document.cookie!=='login=second') throw Error('lost on EOF')")],
    ] {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_osminiai"))
            .arg("--home").arg(home.path()).args(["--memory-only", "mcp"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true)
            .spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        for (id, params) in calls.iter().enumerate() {
            let request = json!({"jsonrpc":"2.0","method":"tools/call","id":id,"params":params});
            stdin.write_all(format!("{request}\n").as_bytes()).await.unwrap();
        }
        drop(stdin);
        let out = child.wait_with_output().await.unwrap();
        assert!(out.status.success());
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout.lines().count(), calls.len(), "{stdout}");
        for line in stdout.lines() {
            let response: Value = serde_json::from_str(line).unwrap();
            assert_eq!(response["result"]["isError"], false, "{line}");
        }
    }
    server.abort();
}

/// `osminiai host` edits the home of the running app, not `<cwd>/.osminiai`.
#[test]
fn host_cli_edits_the_running_app_home() {
    let temp = tempfile::tempdir().unwrap();
    let user = temp.path().join("user");
    let app_home = temp.path().join("OSminiAI").join(".osminiai");
    let cwd = temp.path().join("elsewhere");
    fs::create_dir_all(&user).unwrap();
    fs::create_dir_all(&app_home).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let publish = |pid: u32| {
        let record = json!({"url": format!("http://127.0.0.1:{port}"), "port": port, "pid": pid, "home": app_home});
        fs::write(user.join("desktop.json"), record.to_string()).unwrap();
    };
    let host = |args: &[&str], env: &[(&str, &Path)]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_osminiai"));
        cmd.arg("host")
            .args(args)
            .current_dir(&cwd)
            .env("HOME", temp.path())
            .env("USERPROFILE", temp.path())
            .env("OSMINIAI_USER_DIR", &user)
            .env("OSMINIAI_NO_COMPANION", "1")
            .env_remove("OSMINIAI_HOME")
            .env_remove("OSMINIAI_AGENT_COMMAND");
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned())
    };

    // Live record (this test process is alive and the port is listening).
    publish(std::process::id());
    let (ok, err) = host(&["set", "echo", "allow"], &[]);
    assert!(ok, "{err}");
    assert!(err.contains(&app_home.display().to_string()) && err.contains("running"), "{err}");
    let policy: Value = serde_json::from_slice(&fs::read(app_home.join("host.json")).unwrap()).unwrap();
    assert_eq!(policy["commands"]["echo"], "allow");
    assert!(!cwd.join(".osminiai").exists());

    // --home and OSMINIAI_HOME still win.
    let flag = temp.path().join("flag");
    let (ok, err) = host(&["show", "--home", flag.to_str().unwrap()], &[]);
    assert!(ok && err.contains(&flag.display().to_string()) && err.contains("--home"), "{err}");
    let env_home = temp.path().join("env");
    let (ok, err) = host(&["show"], &[("OSMINIAI_HOME", &env_home)]);
    assert!(ok && err.contains(&env_home.display().to_string()) && err.contains("OSMINIAI_HOME"), "{err}");

    // A stale record (dead pid) is ignored and the current folder is used.
    let mut child = Command::new(env!("CARGO_BIN_EXE_osminiai")).arg("--version").stdout(std::process::Stdio::null()).spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    publish(dead);
    let (ok, err) = host(&["show"], &[]);
    assert!(ok && err.contains(&cwd.join(".osminiai").display().to_string()), "{err}");

    // Agent commands are refused before any home is resolved or printed.
    publish(std::process::id());
    let (ok, err) = host(&["set", "echo", "deny"], &[("OSMINIAI_AGENT_COMMAND", Path::new("1"))]);
    assert!(!ok && err.contains("unavailable to agent commands") && !err.contains("editing"), "{err}");
    let policy: Value = serde_json::from_slice(&fs::read(app_home.join("host.json")).unwrap()).unwrap();
    assert_eq!(policy["commands"]["echo"], "allow");
    drop(listener);
}

fn sleep_command(seconds: u32) -> (&'static str, Vec<String>) {
    #[cfg(unix)]
    {
        ("sleep", vec![seconds.to_string()])
    }
    #[cfg(windows)]
    {
        (
            "ping",
            vec![
                "-n".into(),
                seconds.saturating_add(1).to_string(),
                "127.0.0.1".into(),
            ],
        )
    }
}

/// Background commands ignore the foreground timeout; foreground ones keep it.
#[tokio::test]
async fn background_commands_have_no_foreground_timeout() {
    let (_t, h, _p, k) = setup(false).await;
    let (program, short_args) = sleep_command(2);
    let (_, long_args) = sleep_command(30);
    admin(&h, Action::Set { program: program.into(), mode: Mode::Allow }).unwrap();
    admin(&h, Action::Options { timeout_ms: Some(200), inherit_env: false, real_path: false }).unwrap();
    // Options without --timeout-ms keeps the configured value instead of forcing a default.
    admin(&h, Action::Options { timeout_ms: None, inherit_env: false, real_path: false }).unwrap();
    assert_eq!(show(&h)["policy"]["timeout_ms"], 200);

    let fg = call(&k, "native_run", json!({"program":program,"args":short_args})).await;
    assert_eq!(fg["isError"], true, "{fg}");
    assert!(fg.to_string().contains("timeout"), "{fg}");
    // A caller cannot extend the configured foreground limit.
    let fg = call(&k, "native_run", json!({"program":program,"args":short_args,"timeout_ms":60000})).await;
    assert!(fg.to_string().contains("timeout"), "{fg}");

    let started = call(&k, "native_start", json!({"program":program,"args":long_args})).await;
    let id: Value = serde_json::from_str(started["content"][0]["text"].as_str().unwrap()).unwrap();
    let limited = call(&k, "native_start", json!({"program":program,"args":long_args,"timeout_ms":100})).await;
    let limited: Value = serde_json::from_str(limited["content"][0]["text"].as_str().unwrap()).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    let list = call(&k, "native_list", json!({})).await;
    let list: Value = serde_json::from_str(list["content"][0]["text"].as_str().unwrap()).unwrap();
    let status = |id: &Value| list.as_array().unwrap().iter().find(|j| j["id"] == id["id"]).unwrap()["status"].clone();
    assert!(status(&id).is_null(), "background job was killed: {list}");
    assert_eq!(status(&limited), 124, "explicit background timeout applies: {list}");
    call(&k, "native_stop", id.clone()).await;
    for _ in 0..50 {
        let log = call(&k, "native_log", id.clone()).await;
        let log: Value = serde_json::from_str(log["content"][0]["text"].as_str().unwrap()).unwrap();
        if !log["status"].is_null() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("native_stop did not end the background job");
}

/// Approval records describe the timeout that will actually apply.
#[tokio::test]
async fn approval_records_effective_timeout() {
    let (_t, h, _p, k) = setup(false).await;
    let (program, args) = sleep_command(0);
    admin(&h, Action::Set { program: program.into(), mode: Mode::Ask }).unwrap();
    let requests = || show(&h)["requests"].as_object().unwrap().values().cloned().collect::<Vec<_>>();
    let pending = |background: bool| {
        requests().into_iter().find(|r| r["background"] == background).unwrap()
    };
    call(&k, "native_run", json!({"program":program,"args":args})).await;
    assert_eq!(pending(false)["timeout_ms"], 600_000);
    call(&k, "native_start", json!({"program":program,"args":args})).await;
    assert!(pending(true)["timeout_ms"].is_null(), "{:?}", requests());
}

/// Without a default timeout, the number of running background commands stays bounded.
#[tokio::test]
async fn background_commands_are_capped() {
    let (_t, h, _p, k) = setup(false).await;
    let (program, args) = sleep_command(30);
    admin(&h, Action::Set { program: program.into(), mode: Mode::Allow }).unwrap();
    let mut ids = vec![];
    for _ in 0..32 {
        let r = call(&k, "native_start", json!({"program":program,"args":args})).await;
        ids.push(serde_json::from_str::<Value>(r["content"][0]["text"].as_str().unwrap()).unwrap());
    }
    let over = call(&k, "native_start", json!({"program":program,"args":args})).await;
    assert_eq!(over["isError"], true, "{over}");
    assert!(over.to_string().contains("32 background processes already running"), "{over}");
    for id in ids {
        call(&k, "native_stop", id).await;
    }
}

#[tokio::test]
async fn signin_endpoints_enforce_owner_auth_and_security_headers() {
    let (_t, h, _, k) = setup(false).await;
    let key_resp = admin(&h, Action::Key).unwrap();
    let key = key_resp["dashboard_key"].as_str().unwrap().to_string();
    let app = osminiai::server::router(k.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // Missing key -> 403 on all signin routes
    for (method, path, body) in [
        (
            reqwest::Method::POST,
            "/api/host/signin/start",
            Some(json!({"session":"demo","url":"https://example.com"})),
        ),
        (
            reqwest::Method::GET,
            "/api/host/signin/frame?session_id=missing",
            None,
        ),
        (
            reqwest::Method::POST,
            "/api/host/signin/input",
            Some(json!({"session_id":"missing","kind":"reload"})),
        ),
        (
            reqwest::Method::POST,
            "/api/host/signin/close",
            Some(json!({"session_id":"missing"})),
        ),
    ] {
        let mut req = client.request(method, format!("{base}{path}")).header("Origin", &base);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), 403, "missing key should fail on {path}");
        assert_eq!(
            resp.headers().get("cache-control").and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert_eq!(
            resp.headers().get("x-frame-options").and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
    }

    // Bad key -> 403
    let resp = client
        .post(format!("{base}/api/host/signin/start"))
        .header("Origin", &base)
        .header("X-Host-Key", "wrong-key")
        .json(&json!({"session":"demo","url":"https://example.com"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);

    // Missing Origin on POST -> 403
    let resp = client
        .post(format!("{base}/api/host/signin/start"))
        .header("X-Host-Key", &key)
        .json(&json!({"session":"demo","url":"https://example.com"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);

    // Bad Origin on POST and GET -> 403
    let resp = client
        .post(format!("{base}/api/host/signin/start"))
        .header("Origin", "http://evil.example")
        .header("X-Host-Key", &key)
        .json(&json!({"session":"demo","url":"https://example.com"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);

    let resp = client
        .get(format!("{base}/api/host/signin/frame?session_id=missing"))
        .header("Origin", "http://evil.example")
        .header("X-Host-Key", &key)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);

    // Agent headers blocked by exclude_agents even with valid key and Origin
    for (hdr, val) in [
        ("X-OSminiAI-Agent", "1"),
        ("User-Agent", "Mozilla/5.0 OSminiAI-Agent"),
    ] {
        let resp = client
            .get(format!("{base}/api/host/signin/frame?session_id=missing"))
            .header("X-Host-Key", &key)
            .header(hdr, val)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 403, "agent header {hdr} must be blocked");
    }

    // Valid owner GET /frame returns active: false with no-store & DENY headers
    let resp = client
        .get(format!("{base}/api/host/signin/frame?session_id=missing"))
        .header("X-Host-Key", &key)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers().get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        resp.headers().get("x-frame-options").and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["active"], false);

    // Valid owner POST /start fails cleanly when keep_login is off
    let resp = client
        .post(format!("{base}/api/host/signin/start"))
        .header("Origin", &base)
        .header("X-Host-Key", &key)
        .json(&json!({"session":"demo","url":"https://example.com"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);

    // Valid owner POST /close returns ok when nothing is active
    let resp = client
        .post(format!("{base}/api/host/signin/close"))
        .header("Origin", &base)
        .header("X-Host-Key", &key)
        .json(&json!({"session_id":"missing"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["closed"], false);

    server.abort();
}

#[test]
fn host_sign_in_cli_points_to_dashboard_and_refuses_agents() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    admin(&home, Action::KeepLogin { session: "demo".into() }).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .arg("--home")
        .arg(&home)
        .args(["--no-update-check", "host", "sign-in", "demo"])
        .env_remove("OSMINIAI_AGENT_COMMAND")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["dashboard_path"], "/host");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or("")
            .contains("Host settings"),
        "{body}"
    );

    let denied = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .arg("--home")
        .arg(&home)
        .args(["--no-update-check", "host", "sign-in", "demo"])
        .env("OSMINIAI_AGENT_COMMAND", "1")
        .output()
        .unwrap();
    assert!(!denied.status.success());
    assert!(
        String::from_utf8_lossy(&denied.stderr).contains("unavailable to agent commands"),
        "stderr: {}",
        String::from_utf8_lossy(&denied.stderr)
    );
}
