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
    assert!(html.contains("Import Workflow / Pipeline"));
    assert!(html.contains("Paste JSON / bundle"));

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
    for name in [
        "skills_list",
        "skills_get",
        "skills_save",
        "skills_run",
        "skills_import",
        "skills_export",
    ] {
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

fn second_skill() -> &'static str {
    r#"{
      "name": "read-note",
      "description": "Read a note from the workspace",
      "inputs": {
        "title": {"description": "File name without extension", "required": true}
      },
      "snapshot_before": false,
      "steps": [
        {"id": "read", "action": "vfs_read", "path": "{{title}}.txt"}
      ]
    }"#
}

fn pipeline_skill() -> &'static str {
    r#"{
      "name": "note-pipeline",
      "description": "Write a note, then run the read-note skill",
      "depends_on": ["write-note", "read-note"],
      "inputs": {
        "title": {"description": "File name without extension", "required": true, "default": "pipe"}
      },
      "snapshot_before": true,
      "steps": [
        {"id": "write", "action": "run_skill", "name": "write-note", "vars": {"title": "{{title}}", "body": "from-pipeline"}},
        {"id": "read", "action": "run_skill", "name": "read-note", "vars": {"title": "{{title}}"}}
      ]
    }"#
}

#[tokio::test]
async fn import_single_bundle_overwrite_skip_and_reject_unsafe() {
    let (_dir, kernel) = boot().await;
    let single = kernel.skills_import_json(write_note_skill(), false, false);
    assert_eq!(single.imported, vec!["write-note".to_string()]);
    assert!(single.errors.is_empty());

    let skipped = kernel.skills_import_json(write_note_skill(), false, false);
    assert_eq!(skipped.skipped, vec!["write-note".to_string()]);
    assert!(skipped.imported.is_empty());

    let overwritten = kernel.skills_import_json(write_note_skill(), true, false);
    assert_eq!(overwritten.imported, vec!["write-note".to_string()]);

    let bundle = json!({
        "version": 1,
        "skills": [
            serde_json::from_str::<Value>(second_skill()).unwrap(),
            {"name": "../escape", "steps": [{"id": "a", "action": "vfs_read", "path": "x"}]}
        ]
    });
    let imported = kernel.skills_import_value(bundle, false, false);
    assert_eq!(imported.imported, vec!["read-note".to_string()]);
    assert!(!imported.errors.is_empty());

    let array_bundle = json!([serde_json::from_str::<Value>(pipeline_skill()).unwrap()]);
    let dry = kernel.skills_import_value(array_bundle, false, true);
    assert_eq!(dry.imported, vec!["note-pipeline".to_string()]);
    assert!(dry.dry_run);
    assert!(kernel.skills_get("note-pipeline").is_err());
}

#[tokio::test]
async fn directory_import_and_export_round_trip() {
    let (dir, kernel) = boot().await;
    let pack = dir.path().join("pack");
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("write-note.json"), write_note_skill()).unwrap();
    fs::write(pack.join("read-note.json"), second_skill()).unwrap();
    fs::write(pack.join("notes.txt"), b"ignore me").unwrap();

    let imported = kernel
        .skills_import_path(&pack, false, false)
        .unwrap();
    assert!(imported.imported.contains(&"write-note".to_string()));
    assert!(imported.imported.contains(&"read-note".to_string()));

    let exported = kernel.skills_export(None).unwrap();
    assert_eq!(exported["version"], 1);
    let names: Vec<_> = exported["skills"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["name"].as_str().map(|n| n.to_string()))
        .collect();
    assert!(names.contains(&"write-note".to_string()));
    assert!(names.contains(&"read-note".to_string()));

    let (_dir2, other) = boot().await;
    let round = other.skills_import_value(exported, false, false);
    assert!(round.errors.is_empty(), "{round:?}");
    assert!(round.imported.contains(&"write-note".to_string()));
    other
        .skills_run(
            "default",
            "write-note",
            BTreeMap::from([
                ("title".into(), json!("round")),
                ("body".into(), json!("trip")),
            ]),
            false,
        )
        .await
        .unwrap();
    assert_eq!(other.vfs_read("default", "round.txt").unwrap(), b"trip");
}

#[tokio::test]
async fn run_skill_pipeline_and_cycle_detection() {
    let (_dir, kernel) = boot().await;
    kernel.skills_import_json(write_note_skill(), false, false);
    kernel.skills_import_json(second_skill(), false, false);
    kernel.skills_import_json(pipeline_skill(), false, false);
    let result = kernel
        .skills_run(
            "default",
            "note-pipeline",
            BTreeMap::from([("title".into(), json!("pipe"))]),
            false,
        )
        .await
        .unwrap();
    assert!(result.ok, "{result:?}");
    assert_eq!(
        kernel.vfs_read("default", "pipe.txt").unwrap(),
        b"from-pipeline"
    );

    let cycle_a = r#"{
      "name": "cycle-a",
      "description": "Calls cycle-b",
      "snapshot_before": false,
      "steps": [{"id": "next", "action": "run_skill", "name": "cycle-b"}]
    }"#;
    let cycle_b = r#"{
      "name": "cycle-b",
      "description": "Calls cycle-a",
      "snapshot_before": false,
      "steps": [{"id": "next", "action": "run_skill", "name": "cycle-a"}]
    }"#;
    let cyclic = kernel.skills_import_value(
        json!([
            serde_json::from_str::<Value>(cycle_a).unwrap(),
            serde_json::from_str::<Value>(cycle_b).unwrap()
        ]),
        false,
        false,
    );
    assert!(cyclic.imported.is_empty(), "{cyclic:?}");
    assert_eq!(cyclic.errors.len(), 2);
    assert!(kernel.skills_get("cycle-a").is_err());
}

#[test]
fn cli_skills_import_export_directory_and_stdin() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let pack = dir.path().join("pack");
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("write-note.json"), write_note_skill()).unwrap();
    fs::write(pack.join("read-note.json"), second_skill()).unwrap();

    let dry = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "skills",
            "import",
            pack.to_str().unwrap(),
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert!(!home.join("skills").join("write-note.json").is_file());

    let imported = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "skills",
            "import",
            pack.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    assert!(home.join("skills").join("write-note.json").is_file());

    let skipped = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "skills",
            "import",
            pack.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(skipped.status.success());
    assert!(String::from_utf8_lossy(&skipped.stdout).contains("skipped"));

    let out = dir.path().join("bundle.json");
    let exported = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "skills",
            "export",
            "--all",
            "--out",
            out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let bundle = fs::read_to_string(&out).unwrap();
    assert!(bundle.contains("write-note"));
    assert!(bundle.contains("\"version\": 1"));

    let home2 = dir.path().join("home2");
    fs::create_dir_all(&home2).unwrap();
    let mut child = Command::new(bin())
        .args([
            "--home",
            home2.to_str().unwrap(),
            "skills",
            "import",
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
        .write_all(bundle.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(home2.join("skills").join("read-note.json").is_file());
}

#[tokio::test]
async fn http_and_mcp_skills_import_export() {
    let (_dir, kernel) = boot().await;
    let base = spawn_server(kernel.clone()).await;
    let client = reqwest::Client::new();

    let imported: Value = client
        .post(format!("{base}/v1/skills/import"))
        .json(&json!({
            "overwrite": false,
            "payload": serde_json::from_str::<Value>(write_note_skill()).unwrap()
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imported["imported"][0], "write-note");

    let skipped: Value = client
        .post(format!("{base}/v1/skills/import"))
        .json(&json!({
            "skills": [serde_json::from_str::<Value>(write_note_skill()).unwrap()]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(skipped["skipped"][0], "write-note");

    let export = client
        .get(format!("{base}/v1/skills/export?name=write-note"))
        .send()
        .await
        .unwrap();
    assert_eq!(export.status().as_u16(), 200);
    let disposition = export
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(disposition.contains("write-note.json"), "{disposition}");
    let exported: Value = export.json().await.unwrap();
    assert_eq!(exported["name"], "write-note");

    let mcp = McpServer::new(kernel);
    let skill: Value = serde_json::from_str(second_skill()).unwrap();
    let imported = mcp
        .handle_value(json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"skills_import","arguments":{"skill": skill}}
        }))
        .await
        .unwrap();
    assert_eq!(imported["result"]["isError"], false);
    let text = imported["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("read-note"));

    let exported = mcp
        .handle_value(json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"skills_export","arguments":{"name":"read-note"}}
        }))
        .await
        .unwrap();
    assert_eq!(exported["result"]["isError"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_skills_run_locally_then_forward_to_live_activity() {
    let (home, kernel) = boot().await;
    let user = tempdir().unwrap();
    fs::write(
        home.path().join("agent_providers.json"),
        r#"{"local":{"policy":"never"}}"#,
    )
    .unwrap();
    kernel.skills_save_json(write_note_skill()).unwrap();
    kernel.skills_save_json(r#"{
        "name":"choose","description":"Choose a model",
        "steps":[{"id":"choose","action":"ai","args":{"task":"debug rust code","bot":"Helper","pick_only":true}}]
    }"#).unwrap();
    let run = |session: &str, args: &[&str]| {
        Command::new(bin())
            .env("OSMINIAI_USER_DIR", user.path())
            .arg("--home")
            .arg(home.path())
            .args(["--session", session, "skills", "run"])
            .args(args)
            .output()
            .unwrap()
    };
    let picks = || {
        kernel
            .activity_recent(50)
            .iter()
            .filter(|e| {
                e.detail["bot"] == "Helper"
                    && e.message.starts_with("Picked Kilo AI Gateway (free)")
            })
            .count()
    };
    let local = run("custom", &["choose"]);
    assert!(local.status.success(), "{local:?}");
    assert_eq!(picks(), 0);
    let url = spawn_server(kernel.clone()).await;
    fs::write(
        home.path().join("desktop.json"),
        json!({"url":url,"pid":std::process::id(),"home":home.path()}).to_string(),
    )
    .unwrap();
    let live = run("custom", &["choose"]);
    assert!(live.status.success(), "{live:?}");
    assert_eq!(picks(), 1);
    for output in [local, live] {
        let result: osminiai::skills::SkillRunResult =
            serde_json::from_slice(&output.stdout).unwrap();
        assert!(result.ok);
        assert_eq!(result.session, "custom");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim_end(),
            serde_json::to_string_pretty(&result).unwrap()
        );
    }
    let dry = run(
        "custom",
        &[
            "write-note",
            "--var",
            "title=test",
            "--var",
            "body=01=x",
            "--dry-run",
        ],
    );
    assert!(dry.status.success(), "{dry:?}");
    let result: Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(result["dry_run"], true);
    assert_eq!(result["inputs"], json!({"title":"test","body":"01=x"}));
    // A local retry would have full permissions and incorrectly succeed.
    kernel
        .create_session(Some("ro"), "reader", Capabilities::read_only())
        .unwrap();
    let failed = run("ro", &["write-note", "--var", "title=denied"]);
    assert_eq!(failed.status.code(), Some(1));
    let result: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(result["ok"], false);
    assert_eq!(
        String::from_utf8(failed.stderr).unwrap().trim_end(),
        format!("osminiai: {}", result["error"].as_str().unwrap())
    );
}
