use osminiai::config::{Capabilities, HttpPolicy, KernelConfig, NativePolicy};
use osminiai::http_tool::HttpRequest;
use osminiai::mcp::McpServer;
use osminiai::Kernel;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn boot() -> (tempfile::TempDir, Kernel) {
    let dir = tempdir().unwrap();
    let mut cfg = KernelConfig::new(dir.path().to_path_buf());
    cfg.memory_only = true;
    cfg.workers = 4;
    let kernel = Kernel::boot(cfg).await.unwrap();
    (dir, kernel)
}

#[tokio::test]
async fn vfs_snapshot_and_escape() {
    let (_dir, kernel) = boot().await;
    kernel.vfs_write("default", "a.txt", b"one").unwrap();
    let snap = kernel.snapshot_create("default", Some("s1")).unwrap();
    kernel.vfs_write("default", "a.txt", b"two").unwrap();
    kernel.snapshot_rollback("default", &snap.id).unwrap();
    assert_eq!(kernel.vfs_read("default", "a.txt").unwrap(), b"one");
    assert!(kernel.vfs_write("default", "../nope.txt", b"x").is_err());
}

#[tokio::test]
async fn wasm_and_native_policy() {
    let (_dir, kernel) = boot().await;
    let add = kernel
        .wasm_run(
            "default",
            r#"(module (func (export "add") (param i32 i32) (result i32) local.get 0 local.get 1 i32.add))"#
                .as_bytes(),
            &[],
            &[],
            Some("add"),
            &[2, 3],
            Some(100_000),
            Some(1000),
        )
        .unwrap();
    assert_eq!(add.result.as_deref(), Some("I32(5)"));

    let host = kernel
        .native_run("default", "hostname", &[], Some(2000))
        .await
        .unwrap();
    assert_eq!(host.status, 0);

    let denied = kernel
        .native_run("default", "python", &[], Some(500))
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("allowlist") || denied.to_string().contains("policy"));
}

#[tokio::test]
async fn http_policy_and_local_fetch() {
    let (_dir, kernel) = boot().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 1024];
        let _ = socket.read(&mut buf).await;
        let body = "<html><body><h1>Hi</h1><p>local</p></body></html>";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = socket.write_all(resp.as_bytes()).await;
    });

    let policy = HttpPolicy {
        allow_domains: vec!["127.0.0.1".into()],
        ..HttpPolicy::default()
    };
    kernel.set_http_policy(policy);

    let url = format!("http://{addr}/");
    let resp = kernel
        .http_fetch(
            "default",
            HttpRequest {
                method: "GET".into(),
                url: url.clone(),
                headers: HashMap::new(),
                body: None,
                extract_text: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(resp.status, 200);
    let text = resp.text.unwrap_or_default().to_lowercase();
    assert!(text.contains("hi"));

    let blocked = kernel
        .http_fetch(
            "default",
            HttpRequest {
                method: "GET".into(),
                url: "https://example.com".into(),
                headers: HashMap::new(),
                body: None,
                extract_text: false,
            },
        )
        .await
        .unwrap_err();
    assert!(blocked.to_string().contains("allowlist") || blocked.to_string().contains("policy"));
}

#[tokio::test]
async fn scheduler_caps_memory_pubsub() {
    let (_dir, kernel) = boot().await;
    kernel
        .create_session(Some("ro"), "reader", Capabilities::read_only())
        .unwrap();
    assert!(kernel.vfs_write("ro", "x.txt", b"no").is_err());
    kernel.vfs_write("default", "ok.txt", b"yes").unwrap();

    let mut rx = kernel.subscribe();
    kernel
        .memory_set(
            "default",
            "ns",
            "k",
            json!({"v": 1}),
            vec!["t".into()],
            None,
        )
        .unwrap();
    kernel
        .publish("default", "topic", json!({"ok": true}))
        .unwrap();
    let event = tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(event.topic.contains("ns") || event.topic == "topic");

    let a = kernel
        .task_submit("default", "a", 1, vec![], json!({"kind":"echo","n":1}))
        .unwrap();
    let b = kernel
        .task_submit(
            "default",
            "b",
            9,
            vec![a.id.clone()],
            json!({"kind":"sleep","ms": 20}),
        )
        .unwrap();
    let done_a = kernel.wait_task(&a.id, 3000).await.unwrap();
    let done_b = kernel.wait_task(&b.id, 3000).await.unwrap();
    assert_eq!(format!("{:?}", done_a.status), "Succeeded");
    assert_eq!(format!("{:?}", done_b.status), "Succeeded");
}

#[tokio::test]
async fn mcp_tools_list_and_call() {
    let (_dir, kernel) = boot().await;
    let mcp = McpServer::new(kernel);
    let init = mcp
        .handle_value(json!({
            "jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"test","version":"0"}}
        }))
        .await
        .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "osminiai");

    let listed = mcp
        .handle_value(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}))
        .await
        .unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "vfs_write"));
    assert!(tools.iter().any(|t| t["name"] == "wasm_run"));
    assert!(tools.iter().any(|t| t["name"] == "http_fetch"));

    let write = mcp
        .handle_value(json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"vfs_write","arguments":{"path":"mcp.txt","content":"from-mcp"}}
        }))
        .await
        .unwrap();
    assert_eq!(write["result"]["isError"], false);

    let read = mcp
        .handle_value(json!({
            "jsonrpc":"2.0","id":4,"method":"tools/call",
            "params":{"name":"vfs_read","arguments":{"path":"mcp.txt"}}
        }))
        .await
        .unwrap();
    let text = read["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("from-mcp"));
}

#[tokio::test]
async fn native_timeout_via_kernel() {
    let (_dir, kernel) = boot().await;
    let policy = NativePolicy {
        timeout_ms: 150,
        ..NativePolicy::default()
    };
    kernel.set_native_policy(policy);
    #[cfg(unix)]
    let (program, args) = ("sleep", vec!["4".into()]);
    #[cfg(windows)]
    let (program, args) = ("ping", vec!["-n".into(), "6".into(), "127.0.0.1".into()]);
    let err = kernel
        .native_run("default", program, &args, Some(150))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("timeout"));
}

#[tokio::test]
async fn mcp_stdio_end_to_end() {
    let dir = tempdir().unwrap();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args([
            "--home",
            dir.path().to_str().unwrap(),
            "--memory-only",
            "mcp",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut lines = tokio::io::BufReader::new(stdout).lines();

    async fn send(stdin: &mut tokio::process::ChildStdin, msg: &str) {
        stdin.write_all(msg.as_bytes()).await.unwrap();
        stdin.write_all(b"\n").await.unwrap();
        stdin.flush().await.unwrap();
    }

    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"e2e","version":"0"}}}"#,
    )
    .await;
    let init: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "osminiai");

    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    )
    .await;
    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
    )
    .await;
    let listed: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "vfs_read"));

    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"vfs_write","arguments":{"path":"e2e.txt","content":"stdio-mcp"}}}"#,
    )
    .await;
    let write: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(write["result"]["isError"], false);

    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"vfs_read","arguments":{"path":"e2e.txt"}}}"#,
    )
    .await;
    let read: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    let text = read["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("stdio-mcp"));

    drop(stdin);
    let _ = child.kill().await;
}
