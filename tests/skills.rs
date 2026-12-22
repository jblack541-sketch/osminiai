use osminiai::config::{Capabilities, KernelConfig};
use osminiai::mcp::McpServer;
use osminiai::server::router;
use osminiai::skills::{parse_skill_json, validate_skill_name};
use osminiai::Kernel;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::process::Command;
use tempfile::tempdir;
use tokio::net::TcpListener;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_osminiai")
}

async fn boot() -> (tempfile::TempDir, Kernel) {
    let dir = tempdir().unwrap();
    let mut cfg = KernelConfig::new(dir.path().to_path_buf());
    cfg.memory_only = true;
    cfg.workers = 2;
    let kernel = Kernel::boot(cfg).await.unwrap();
    (dir, kernel)
}

fn write_note_skill() -> &'static str {
    r#"{
      "name": "write-note",
      "description": "Write a note into the workspace",
      "inputs": {
        "title": {"description": "File name without extension", "required": true},
        "body": {"description": "Note text", "required": false, "default": "hello"}
      },
      "snapshot_before": true,
      "rollback_on_error": true,
      "steps": [
        {"id": "write", "action": "vfs_write", "path": "{{title}}.txt", "content": "{{body}}"},
        {"id": "read", "action": "vfs_read", "path": "{{title}}.txt"}
      ]
    }"#
}

fn failing_skill() -> &'static str {
    r#"{
      "name": "fail-after-write",
      "description": "Write a file, then try to read a missing file",
      "inputs": {},
      "snapshot_before": true,
      "rollback_on_error": true,
      "steps": [
        {"id": "write", "action": "vfs_write", "path": "temp.txt", "content": "should disappear"},
        {"id": "missing", "action": "vfs_read", "path": "does-not-exist.txt"}
      ]
    }"#
}

#[test]
fn skill_names_reject_path_traversal() {
    assert!(validate_skill_name("page-snapshot").is_ok());
    assert!(validate_skill_name("../secret").is_err());
    assert!(validate_skill_name("foo/bar").is_err());
    assert!(validate_skill_name("foo\\bar").is_err());
    assert!(validate_skill_name("foo..bar").is_err());
    assert!(parse_skill_json(write_note_skill()).is_ok());
}

#[tokio::test]
async fn skill_run_substitutes_templates_and_snapshots() {
    let (_dir, kernel) = boot().await;
    kernel.skills_save_json(write_note_skill()).unwrap();
    let mut vars = BTreeMap::new();
    vars.insert("title".into(), json!("daily"));
    vars.insert("body".into(), json!("from skill"));
    let result = kernel
        .skills_run("default", "write-note", vars, false)
        .await
        .unwrap();
    assert!(result.ok, "{result:?}");
    assert!(result.snapshot_id.is_some());
    assert_eq!(
        kernel.vfs_read("default", "daily.txt").unwrap(),
        b"from skill"
    );
    assert_eq!(
        result.steps[1].output.as_ref().unwrap()["stdout"],
        json!("from skill")
    );
}

#[tokio::test]
async fn rollback_on_error_restores_workspace() {
    let (_dir, kernel) = boot().await;
    kernel
        .vfs_write("default", "keep.txt", b"original")
        .unwrap();
    kernel.skills_save_json(failing_skill()).unwrap();
    let result = kernel
        .skills_run("default", "fail-after-write", BTreeMap::new(), false)
        .await
        .unwrap();
    assert!(!result.ok);
    assert!(result.rolled_back);
    assert!(kernel.vfs_read("default", "temp.txt").is_err());
    assert_eq!(
        kernel.vfs_read("default", "keep.txt").unwrap(),
        b"original"
    );
}

#[tokio::test]
async fn dry_run_does_not_write_files() {
    let (_dir, kernel) = boot().await;
    kernel.skills_save_json(write_note_skill()).unwrap();
    let mut vars = BTreeMap::new();
    vars.insert("title".into(), json!("preview"));
    let result = kernel
        .skills_run("default", "write-note", vars, true)
        .await
        .unwrap();
    assert!(result.ok);
    assert!(result.dry_run);
    assert!(kernel.vfs_read("default", "preview.txt").is_err());
    let resolved = result.resolved_steps.unwrap();
    assert_eq!(resolved[0].args["path"], json!("preview.txt"));
}

#[tokio::test]
async fn skills_cannot_bypass_session_capabilities_or_mounts() {
    let (dir, kernel) = boot().await;
    kernel.skills_save_json(write_note_skill()).unwrap();
    kernel
        .create_session(Some("ro"), "reader", Capabilities::read_only())
        .unwrap();
    let mut vars = BTreeMap::new();
    vars.insert("title".into(), json!("nope"));
    let denied = kernel
        .skills_run("ro", "write-note", vars, false)
        .await
        .unwrap();
    assert!(!denied.ok);
    assert!(denied
        .error
        .unwrap_or_default()
        .contains("allow_snapshot")
        || denied.steps.iter().any(|s| s
            .error
            .as_deref()
            .unwrap_or("")
            .contains("vfs_write")));

    let assets = dir.path().join("assets");
    fs::create_dir_all(&assets).unwrap();
    fs::write(assets.join("hero.txt"), b"hero").unwrap();
    kernel
        .mount_add(&assets.display().to_string(), "assets", false)
        .unwrap();
    let mount_skill = r#"{
      "name": "write-mount",
      "description": "Attempt to write into a read-only mount",
      "snapshot_before": false,
      "steps": [
        {"id": "write", "action": "vfs_write", "path": "mounts/assets/hero.txt", "content": "hacked"}
      ]
    }"#;
    kernel.skills_save_json(mount_skill).unwrap();
    let blocked = kernel
        .skills_run("default", "write-mount", BTreeMap::new(), false)
        .await
        .unwrap();
    assert!(!blocked.ok);
    assert_eq!(
        fs::read(assets.join("hero.txt")).unwrap(),
        b"hero"
    );
}

#[tokio::test]
async fn custom_adapter_flag_allowlist_still_applies() {
    let (_dir, kernel) = boot().await;
    kernel.set_adapter_config(osminiai::adapters::discover::AdapterFileConfig {
        custom: vec![osminiai::adapters::discover::CustomAdapterConfig {
            name: "echoer".into(),
            binary: "echo".into(),
            candidates: vec!["echo".into()],
            allowed_flags: vec!["-n".into()],
            timeout_ms: Some(5_000),
        }],
        ..Default::default()
    });
    let skill = r#"{
      "name": "bad-flag",
      "description": "Try a custom adapter flag that is not allowed",
      "snapshot_before": false,
      "steps": [
        {"id": "run", "action": "custom", "name": "echoer", "args": ["--evil"]}
      ]
    }"#;
    kernel.skills_save_json(skill).unwrap();
    let result = kernel
        .skills_run("default", "bad-flag", BTreeMap::new(), false)
        .await
        .unwrap();
    assert!(!result.ok);
    let err = result.error.unwrap_or_default();
    assert!(
        err.contains("not allowed") || err.contains("policy") || err.contains("flag"),
        "{err}"
    );
}

#[test]
fn cli_skills_list_show_add_run_remove() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let skill_path = dir.path().join("write-note.json");
    fs::write(&skill_path, write_note_skill()).unwrap();

    let add = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "skills",
            "add",
            skill_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    assert!(home.join("skills").join("write-note.json").is_file());

    let list = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "skills", "list"])
        .output()
        .unwrap();
    assert!(list.status.success());
    let listed = String::from_utf8_lossy(&list.stdout);
    assert!(listed.contains("write-note"));
    assert!(listed.contains("Write a note"));

    let show = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "skills",
            "show",
            "write-note",
        ])
        .output()
        .unwrap();
    assert!(show.status.success());
    assert!(String::from_utf8_lossy(&show.stdout).contains("vfs_write"));

    let dry = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "skills",
            "run",
            "write-note",
            "--var",
            "title=cli-note",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert!(String::from_utf8_lossy(&dry.stdout).contains("cli-note.txt"));

    let run = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "skills",
            "run",
            "write-note",
            "--var",
            "title=cli-note",
            "--var",
            "body=from-cli",
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let read = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "vfs",
            "read",
            "cli-note.txt",
        ])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&read.stdout), "from-cli");

    let remove = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "skills",
            "remove",
            "write-note",
        ])
        .output()
        .unwrap();
    assert!(remove.status.success());
    assert!(!home.join("skills").join("write-note.json").is_file());
}

#[test]
fn cli_skills_add_from_stdin_and_rejects_bad_name() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let mut child = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "skills",
            "add",
            "--stdin",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(write_note_skill().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let bad = dir.path().join("bad.json");
    fs::write(
        &bad,
        r#"{"name":"../escape","description":"nope","steps":[{"id":"a","action":"vfs_read","path":"x"}]}"#,
    )
    .unwrap();
    let rejected = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "skills",
            "add",
            bad.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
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

#[tokio::test]
async fn http_skills_endpoints_and_ui_render() {
    let (_dir, kernel) = boot().await;
    let base = spawn_server(kernel).await;
    let client = reqwest::Client::new();

    let ui = client.get(format!("{base}/ui")).send().await.unwrap();
    assert_eq!(ui.status().as_u16(), 200);
    let html = ui.text().await.unwrap();
    assert!(html.contains("OSminiAI"));
    assert!(html.contains("Skills"));
    assert!(html.contains("Run Skill"));

    let save = client
        .post(format!("{base}/v1/skills"))
        .json(&serde_json::from_str::<Value>(write_note_skill()).unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(save.status().as_u16(), 200);

    let listed: Value = client
        .get(format!("{base}/v1/skills"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(listed["skills"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["name"] == "write-note"));

    let shown: Value = client
        .get(format!("{base}/v1/skills/write-note"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(shown["skill"]["name"], "write-note");

    let dry: Value = client
        .post(format!("{base}/v1/skills/write-note/run"))
        .json(&json!({"session":"default","vars":{"title":"http-note"},"dry_run":true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dry["ok"], true);
    assert_eq!(dry["result"]["dry_run"], true);

    let ran: Value = client
        .post(format!("{base}/v1/skills/write-note/run"))
        .json(&json!({"session":"default","vars":{"title":"http-note","body":"from-http"}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ran["ok"], true);
    assert!(ran["result"]["snapshot_id"].as_str().is_some());

    let file: Value = client
        .get(format!(
            "{base}/v1/vfs/file?session=default&path=http-note.txt"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(file["content"], "from-http");

    let deleted = client
        .delete(format!("{base}/v1/skills/write-note"))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status().as_u16(), 200);
}

#[tokio::test]
async fn mcp_skills_tools_list_save_and_run() {
    let (_dir, kernel) = boot().await;
    let mcp = McpServer::new(kernel);
    let listed = mcp
        .handle_value(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}))
        .await
        .unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap();
    for name in ["skills_list", "skills_get", "skills_save", "skills_run"] {
        assert!(tools.iter().any(|t| t["name"] == name), "{name}");
    }

    let skill: Value = serde_json::from_str(write_note_skill()).unwrap();
    let save = mcp
        .handle_value(json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"skills_save","arguments":{"skill": skill}}
        }))
        .await
        .unwrap();
    assert_eq!(save["result"]["isError"], false);

    let run = mcp
        .handle_value(json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"skills_run","arguments":{"name":"write-note","vars":{"title":"mcp-note","body":"from-mcp"}}}
        }))
        .await
        .unwrap();
    assert_eq!(run["result"]["isError"], false);
    let text = run["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("mcp-note.txt") || text.contains("\"ok\": true"));
}
