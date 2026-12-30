use base64::{engine::general_purpose::STANDARD, Engine};
use osminiai::{
    host::{admin, Action},
    Capabilities, Kernel, KernelConfig, McpServer,
};
use serde_json::{json, Value};

async fn setup() -> (tempfile::TempDir, Kernel, McpServer) {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = KernelConfig::new(dir.path().to_owned());
    cfg.memory_only = true;
    let k = Kernel::boot(cfg).await.unwrap();
    let m = McpServer::new(k.clone());
    (dir, k, m)
}
async fn rpc(m: &McpServer, method: &str, p: Value) -> Value {
    m.handle_value(json!({"jsonrpc":"2.0","id":1,"method":method,"params":p}))
        .await
        .unwrap()
}
async fn tool(m: &McpServer, name: &str, args: Value) -> Value {
    rpc(m, "tools/call", json!({"name":name,"arguments":args})).await["result"].clone()
}

#[tokio::test]
async fn catalog_and_prompts() {
    let (_dir, _k, m) = setup().await;
    let init = rpc(&m, "initialize", json!({})).await;
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("Use OSminiAI's built-in tools whenever they can do the job"));
    assert!(instructions.contains("ARM64"));
    assert!(instructions.contains("kernel_info"));
    assert!(instructions.contains("vfs_list"));
    assert!(instructions.contains("https://osminiai.org/agents.md"));
    for cap in ["resources", "tools", "prompts"] {
        assert_eq!(init["result"]["capabilities"][cap]["listChanged"], false)
    }
    let list = rpc(&m, "tools/list", json!({})).await;
    for t in list["result"]["tools"].as_array().unwrap() {
        for h in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            assert!(t["annotations"][h].is_boolean(), "{t}")
        }
        match t["name"].as_str().unwrap() {
            "vfs_read" => assert_eq!(t["annotations"]["readOnlyHint"], true),
            "vfs_delete" => assert_eq!(t["annotations"]["destructiveHint"], true),
            "http_fetch" => assert_eq!(t["annotations"]["openWorldHint"], true),
            _ => (),
        }
    }
    let list = rpc(&m, "prompts/list", json!({})).await;
    let prompts = list["result"]["prompts"].as_array().unwrap();
    assert!(prompts.iter().any(|p| p["name"] == "osminiai_guide"));
    let guide = rpc(&m, "resources/read", json!({"uri":"osminiai://guide"})).await;
    assert!(guide["result"]["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("osminiai connect"));
    assert!(prompts.len() >= 3);
    for p in prompts {
        let r = rpc(
            &m,
            "prompts/get",
            json!({"name":p["name"],"arguments":{"goal":"example"}}),
        )
        .await;
        assert!(r["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("example"))
    }
    assert!(rpc(&m, "prompts/get", json!({"name":"unknown"})).await["error"].is_object())
}

#[tokio::test]
async fn resources_are_scoped_bounded_and_filtered() {
    let (dir, k, m) = setup().await;
    admin(
        dir.path(),
        Action::Secret {
            name: "test".into(),
            kind: "env".into(),
            key: "TOKEN".into(),
            target: "fake".into(),
            value: "secret123".into(),
        },
    )
    .unwrap();
    k.create_session(Some("other"), "other", Capabilities::all())
        .unwrap();
    let mut caps = Capabilities::all();
    caps.vfs_read = false;
    k.create_session(Some("hidden"), "hidden", caps).unwrap();
    k.vfs_write("hidden", "x", b"hidden").unwrap();
    k.vfs_write("other", "a/b #.txt", b"hello secret123")
        .unwrap();
    k.vfs_write("default", "blob", b"\xffsecret123").unwrap();
    k.vfs_write("default", "secret123", b"skip").unwrap();
    let root = k.session("default").unwrap().vfs.workspace().to_owned();
    std::fs::File::create(root.join("big"))
        .unwrap()
        .set_len(1048577)
        .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path(), root.join("link")).unwrap();
    let list = rpc(&m, "resources/list", json!({})).await;
    assert_eq!(
        list["result"]["resources"].as_array().unwrap().len(),
        2,
        "{list}"
    );
    let r = rpc(
        &m,
        "resources/read",
        json!({"uri":list["result"]["resources"][0]["uri"]}),
    )
    .await;
    assert_eq!(
        r["result"]["contents"][0]["blob"],
        STANDARD.encode(b"\xff[REDACTED]")
    );
    let list = rpc(&m, "resources/list", json!({"session":"other"})).await;
    let r = rpc(
        &m,
        "resources/read",
        json!({"uri":list["result"]["resources"][0]["uri"]}),
    )
    .await;
    assert_eq!(r["result"]["contents"][0]["text"], "hello [REDACTED]");
    assert!(rpc(&m, "resources/list", json!({"session":"hidden"})).await["error"].is_object());
    for suffix in [
        "hidden/x",
        "default/big",
        "default/../leases.guard",
        "default/%2e%2e/leases.guard",
        "default/C%3A/file",
        "default/%5Cfoo",
        "default//etc/passwd",
        "default/mounts/project/x",
        "default/link/private-secrets/store.json",
    ] {
        let r = rpc(
            &m,
            "resources/read",
            json!({"uri":format!("osminiai://workspace/{suffix}")}),
        )
        .await;
        assert!(r["error"].is_object(), "{suffix}")
    }
}

#[tokio::test]
async fn leases_cover_independent_handles_and_expire() {
    let (_dir, k, m) = setup().await;
    let other = osminiai::vfs::Vfs::open(
        k.session("default")
            .unwrap()
            .vfs
            .workspace()
            .parent()
            .unwrap(),
    )
    .unwrap();
    let snapshot = other.snapshot_create(None).unwrap();
    let a = json!({"owner":"alice","path":"d/x"});
    let b = json!({"owner":"bob","path":"d/x"});
    for bad in [
        json!({"owner":"a","path":"../x"}),
        json!({"owner":"a","ttl_secs":0}),
        json!({}),
        json!({"owner":"a","path":"mounts/project/x"}),
    ] {
        assert_eq!(tool(&m, "lock_acquire", bad).await["isError"], true);
    }
    for _ in 0..2 {
        assert_eq!(tool(&m, "lock_acquire", a.clone()).await["isError"], false)
    }
    assert_eq!(tool(&m, "lock_acquire", b.clone()).await["isError"], true);
    assert_eq!(tool(&m, "lock_release", b).await["isError"], true);
    assert_eq!(
        tool(&m, "lock_acquire", json!({"owner":"bob"})).await["isError"],
        true
    );
    assert!(other.write("d/./x", b"no").is_err());
    assert_eq!(
        tool(
            &m,
            "vfs_write",
            json!({"owner":"alice","path":"d/x","content":"yes"})
        )
        .await["isError"],
        false
    );
    assert!(other.append("d/x", b"no").is_err());
    assert!(other.delete("d").is_err());
    assert!(other.snapshot_rollback(&snapshot.id).is_err());
    assert_eq!(other.read("d/x").unwrap(), b"yes");
    k.create_session(Some("second"), "second", Capabilities::all())
        .unwrap();
    k.vfs_write("second", "d/x", b"independent").unwrap();
    assert_eq!(
        tool(&m, "vfs_delete", json!({"owner":"bob","path":"d/x"})).await["isError"],
        true
    );
    other.write("d/y", b"yes").unwrap();
    assert_eq!(tool(&m, "lock_release", a).await["isError"], false);
    other.delete("d/x").unwrap();
    assert_eq!(
        tool(&m, "lock_acquire", json!({"owner":"bob","ttl_secs":1})).await["isError"],
        false
    );
    assert!(k.vfs_write("default", "z", b"no").is_err());
    assert!(tool(&m, "lock_list", json!({}))
        .await
        .to_string()
        .contains("bob"));
    tokio::time::sleep(std::time::Duration::from_millis(1050)).await;
    other.write("z", b"ok").unwrap();
    assert!(!tool(&m, "lock_list", json!({}))
        .await
        .to_string()
        .contains("bob"));
}

#[tokio::test]
async fn aliases_and_wasi_cannot_change_locked_files() {
    let (_dir, k, m) = setup().await;
    let v = k.session("default").unwrap().vfs;
    v.write("d/file", b"original").unwrap();
    let lock = json!({"owner":"a","path":"./d/./file"});
    assert_eq!(tool(&m, "lock_acquire", lock).await["isError"], false);
    for alias in ["./d/file", "D/FILE", "d//./file", "./d"] {
        assert!(v.write(alias, b"bad").is_err());
        assert!(v.delete(alias).is_err());
        assert_eq!(
            tool(&m, "lock_acquire", json!({"owner":"b","path":alias})).await["isError"],
            true
        );
    }
    assert!(k
        .wasm_run("default", b"", &[], &[], None, &[], None, None)
        .unwrap_err()
        .to_string()
        .contains("locked"));
    let root = v.workspace();
    std::fs::hard_link(root.join("d/file"), root.join("hard")).unwrap();
    assert!(v.append("hard", b"bad").is_err());
    #[cfg(unix)]
    for alias in ["alias", r"dir\alias"] {
        std::os::unix::fs::symlink("d", root.join(alias)).unwrap();
        assert!(v.write(&format!("{alias}/file"), b"bad").is_err());
        assert!(v.delete(&format!("{alias}/file")).is_err());
    }
    assert_eq!(v.read("d/file").unwrap(), b"original");
}
