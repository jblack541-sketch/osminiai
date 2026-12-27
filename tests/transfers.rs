use osminiai::{
    host::{admin, Action, Mode},
    http_tool::{BinaryOptions, HttpRequest},
    Capabilities, Kernel, KernelConfig,
};
use serde_json::{json, Value};

async fn setup() -> (tempfile::TempDir, Kernel, String) {
    let t = tempfile::tempdir().unwrap();
    let mut cfg = KernelConfig::new(t.path().join("home"));
    cfg.memory_only = true;
    let k = Kernel::boot(cfg).await.unwrap();
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    use axum::{body::Bytes, response::Html, routing::get, Router};
    let page = r#"<input id="t" value="old">
        <button id="b" onclick="window.clicked=event.isTrusted">Go</button>
        <input id="f" type="file"><div style="height:2000px"></div>"#;
    let app = Router::new()
        .route("/", get(move || async move { Html(page) }))
        .route(
            "/redirect",
            get(|| async { axum::response::Redirect::temporary("http://localhost:1/blocked") }),
        )
        .route(
            "/bin",
            get(|h: axum::http::HeaderMap| async move {
                assert!(h["user-agent"].to_str().unwrap().contains("OSminiAI-Agent"));
                vec![0u8, 255, 128]
            })
            .post(|body: Bytes| async { body }),
        );
    tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    (t, k, url)
}

#[tokio::test]
async fn binary_http() {
    let (t, k, url) = setup().await;
    let home = &k.config().home;
    let project = t.path().join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("dest"), "old").unwrap();
    admin(
        home,
        Action::Bind {
            alias: "p".into(),
            path: project.clone(),
            ask: true,
        },
    )
    .unwrap();
    let req = HttpRequest {
        method: "POST".into(),
        url: format!("{url}/bin"),
        body: None,
        headers: Default::default(),
        extract_text: true,
    };
    let send = |opts: Value| {
        k.http_binary(
            "default",
            req.clone(),
            serde_json::from_value::<BinaryOptions>(opts).unwrap(),
        )
    };
    let r = send(json!({"body_base64":"AP+A","response_base64":true,"save_to":"bin"}))
        .await
        .unwrap();
    assert_eq!(r.body, "AP+A");
    assert!(r.text.is_none());
    assert_eq!(k.vfs_read("default", "bin").unwrap(), [0, 255, 128]);
    let opts = json!({"body_file":"bin","save_to":"mounts/p/dest"});
    assert!(send(opts.clone()).await.is_err());
    let show = || admin(home, Action::Show).unwrap();
    let id = show()["requests"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    admin(
        home,
        Action::Decide {
            id,
            decision: Mode::Allow,
        },
    )
    .unwrap();
    send(opts).await.unwrap();
    assert_eq!(std::fs::read(project.join("dest")).unwrap(), [0, 255, 128]);
    assert_eq!(show()["checkpoints"].as_array().unwrap().len(), 1);
    for opts in [
        json!({"body_base64":"bad!"}),
        json!({"body_file":"../bin"}),
        json!({"body_file":"bin","body_base64":"AA=="}),
        json!({"save_to":"/bad"}),
    ] {
        assert!(send(opts).await.is_err())
    }
    let mut policy = k.http_policy();
    policy.max_response_bytes = 2;
    k.set_http_policy(policy);
    assert!(send(json!({"body_file":"bin","save_to":"partial"}))
        .await
        .is_err());
    assert!(k.vfs_read("default", "partial").is_err());
    assert!(send(json!({"body_file":"bin"})).await.unwrap().truncated);
}

#[tokio::test]
#[ignore = "set TEST_CHROME to a Chrome or headless_shell executable"]
async fn live_input() {
    let (_t, k, url) = setup().await;
    let mut cfg = osminiai::adapters::discover::AdapterFileConfig::default();
    cfg.overrides
        .insert("browser".into(), std::env::var("TEST_CHROME").unwrap());
    k.set_adapter_config(cfg);
    k.enable_warm_browser();
    let session = "default";
    let home = &k.config().home;
    admin(
        home,
        Action::KeepLogin {
            session: session.into(),
        },
    )
    .unwrap();
    k.vfs_write(session, "test.bin", &[0, 255, 128]).unwrap();
    let run = |id, steps| {
        k.adapter_run(
            id,
            "headless_browser_interact",
            json!({"steps":steps,"timeout_ms":20000}),
        )
    };
    let nav = json!({"action":"navigate","url":url});
    run(session, json!([
        nav,
        {"action":"type","selector":"#t","text":"hello"},
        {"action":"press","key":"End"},
        {"action":"hover","selector":"#b"},
        {"action":"click","selector":"#b"},
        {"action":"upload","selector":"#f","path":"test.bin"},
        {"action":"scroll","delta_y":300},
        {"action":"download","url":format!("{url}/bin"),"output":"result.bin"},
        {"action":"eval_js","expression":"if(!window.clicked || t.value!='hello' || f.files[0].size!=3) throw Error('input'); localStorage.test='ok';document.cookie='test=ok; Max-Age=600'"}
    ])).await.unwrap();
    assert_eq!(k.vfs_read(session, "result.bin").unwrap(), [0, 255, 128]);
    let check = |expected| json!([nav,{"action":"eval_js","expression":format!("if((localStorage.test==='ok')!=={expected} || document.cookie.includes('test=ok')!=={expected})throw Error('state '+localStorage.test+' '+document.cookie)")}]);
    run(session, check(true)).await.unwrap();
    k.ensure_session("other", Capabilities::all()).unwrap();
    run("other", check(false)).await.unwrap();
    k.adapter_run(session, "headless_browser_close", json!({}))
        .await
        .unwrap();
    run(session, check(true)).await.unwrap();
    k.adapter_run(session, "headless_browser_close", json!({}))
        .await
        .unwrap();
    admin(
        home,
        Action::ForgetLogins {
            session: session.into(),
        },
    )
    .unwrap();
    run(session, check(false)).await.unwrap();
    k.shutdown_warm_browser().await;
}

#[tokio::test]
async fn redirect_rules_apply_before_save() {
    let (_t, k, url) = setup().await;
    let mut policy = k.http_policy();
    policy.allow_domains = vec!["127.0.0.1".into()];
    k.set_http_policy(policy);
    let req = HttpRequest {
        method: "GET".into(),
        url: format!("{url}/redirect"),
        body: None,
        headers: Default::default(),
        extract_text: false,
    };
    let opts = BinaryOptions {
        save_to: Some("file".into()),
        ..Default::default()
    };
    let err = k.http_binary("default", req, opts).await.unwrap_err();
    assert!(format!("{err:?}").contains("redirect blocked"), "{err:?}");
    assert!(k.vfs_read("default", "file").is_err());
}
