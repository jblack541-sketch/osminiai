use osminiai::{
    host::{admin, Action, Mode},
    scheduler::TaskStatus,
    Kernel, KernelConfig,
};
use serde_json::json;
use std::path::Path;

async fn boot(home: &Path) -> Kernel {
    let mut cfg = KernelConfig::new(home.to_owned());
    cfg.memory_only = true;
    Kernel::boot(cfg).await.unwrap()
}

#[tokio::test]
async fn scheduled_tool_and_runtime_policy() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let k = boot(home).await;
    let tool = k
        .task_submit(
            "default",
            "write",
            0,
            vec![],
            json!({
                "kind":"tool","tool":"vfs_write","arguments":{"path":"proof","content":"ok"}
            }),
        )
        .unwrap();
    assert_eq!(
        k.wait_task(&tool.id, 3000).await.unwrap().status,
        TaskStatus::Succeeded
    );
    assert_eq!(k.vfs_read("default", "proof").unwrap(), b"ok");
    let job = k
        .task_submit(
            "default",
            "restricted",
            0,
            vec![],
            json!({
                "kind":"command","program":"fictional","schedule":{"interval_ms":1000}
            }),
        )
        .unwrap();
    drop(k);
    admin(
        home,
        Action::Set {
            program: "fictional".into(),
            mode: Mode::Deny,
        },
    )
    .unwrap();
    let k = boot(home).await;
    let run = k.wait_task(&job.id, 4000).await.unwrap();
    assert_eq!(run.runs[0]["status"], "failed");
    assert!(run.error.unwrap().contains("denied"));
    k.task_cancel(&job.id).unwrap();
    drop(k);
    assert_eq!(
        boot(home).await.task_status(&job.id).unwrap().status,
        TaskStatus::Cancelled
    );
}

#[tokio::test]
async fn secret_header_no_redirect_and_clean_logs() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let home = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let secret = "my-private-123";
    let result = admin(
        home.path(),
        Action::Secret {
            name: "site".into(),
            kind: "header".into(),
            target: url.clone(),
            key: "X-Token".into(),
            value: secret.into(),
        },
    )
    .unwrap();
    assert!(!result.to_string().contains(secret));
    let k = boot(home.path()).await;
    k.recorder().start();
    k.vfs_write("default", "note", secret.as_bytes()).unwrap();
    k.record("test", None, secret, json!({"detail":secret}));
    assert!(!serde_json::to_string(&k.activity_recent(8))
        .unwrap()
        .contains(secret));
    assert!(!std::fs::read_to_string(home.path().join("recorder.json"))
        .unwrap()
        .contains(secret));
    let serving = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0; 4096];
        let n = stream.read(&mut buf).await.unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).contains("x-token: my-private-123"));
        stream.write_all(format!("HTTP/1.1 302 Found\r\nLocation: /other\r\nX-Echo: {secret}\r\nContent-Length: {}\r\n\r\n{secret}",secret.len()).as_bytes()).await.unwrap();
    });
    let response = k
        .http_fetch(
            "default",
            osminiai::http_tool::HttpRequest {
                method: "GET".into(),
                url,
                headers: Default::default(),
                body: None,
                extract_text: true,
            },
        )
        .await
        .unwrap();
    serving.await.unwrap();
    assert_eq!(response.status, 302);
    assert!(!serde_json::to_string(&response).unwrap().contains(secret));
}

#[tokio::test]
async fn scheduled_skill_needs_project_approval() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    admin(
        &home,
        Action::Bind {
            alias: "app".into(),
            path: project.clone(),
            ask: true,
        },
    )
    .unwrap();
    let k = boot(&home).await;
    k.skills_save_json(r#"{"name":"write-note","steps":[{"id":"write","action":"vfs_write","path":"mounts/app/proof","content":"ok"}]}"#).unwrap();
    let task = k
        .task_submit(
            "default",
            "write",
            0,
            vec![],
            json!({"kind":"skill","name":"write-note"}),
        )
        .unwrap();
    let run = k.wait_task(&task.id, 3000).await.unwrap();
    assert_eq!(run.status, TaskStatus::Failed);
    assert!(!project.join("proof").exists());
    let requests = admin(&home, Action::Show).unwrap()["requests"].clone();
    assert_eq!(requests.as_object().unwrap().len(), 1);
    let attempt = k
        .task_submit(
            "default",
            "approve",
            0,
            vec![],
            json!({"kind":"tool","tool":"approvals_decide"}),
        )
        .unwrap();
    assert_eq!(
        k.wait_task(&attempt.id, 3000).await.unwrap().status,
        TaskStatus::Failed
    );
}

#[tokio::test]
async fn private_store_and_mini_do_not_expose_values() {
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tower::ServiceExt;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let k = boot(&home).await;
    k.mount_add(dir.path().to_str().unwrap(), "parent", false)
        .unwrap();
    let secret = "test-value-sensitive";
    admin(
        &home,
        Action::Secret {
            name: "sample".into(),
            kind: "env".into(),
            target: "fake".into(),
            key: "KEY".into(),
            value: secret.into(),
        },
    )
    .unwrap();
    assert!(k
        .vfs_read("default", "mounts/parent/home/private-secrets/store.json")
        .is_err());
    k.vfs_write("default", "note", secret.as_bytes()).unwrap();
    let reply = osminiai::McpServer::new(k.clone())
        .handle_value(json!({
            "method":"tools/call","id":1,"params":{"name":"vfs_read","arguments":{"path":"note"}}
        }))
        .await
        .unwrap();
    assert!(reply.to_string().contains("[REDACTED]"));
    assert!(!reply.to_string().contains(secret));
    let req = Request::post("/api/companion/status")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .body(Body::from(json!({"message":secret}).to_string()))
        .unwrap();
    let res = osminiai::server::router(k).oneshot(req).await.unwrap();
    assert_eq!(res.status(), 200);
    let body = to_bytes(res.into_body(), 65536).await.unwrap();
    assert!(!String::from_utf8_lossy(&body).contains(secret));
}

#[tokio::test]
async fn recurring_job_is_not_reissued_while_running() {
    use osminiai::scheduler::Scheduler;
    use tokio::time::{timeout, Duration};
    let queue = Scheduler::new();
    let task = queue
        .submit(
            "default",
            "single",
            0,
            vec![],
            json!({"schedule":{"interval_ms":1000}}),
        )
        .unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), queue.next_ready())
            .await
            .unwrap()
            .id,
        task.id
    );
    assert!(timeout(Duration::from_millis(1100), queue.next_ready())
        .await
        .is_err());
    queue.finish(&task.id, TaskStatus::Succeeded, Some(json!("ok")), None);
    let saved = queue.status(&task.id).unwrap();
    assert_eq!(saved.runs[0]["result"], "ok");
    assert!(saved.next_ms.unwrap() >= saved.finished_ms.unwrap() + 1000);
}
