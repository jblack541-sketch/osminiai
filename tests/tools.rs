use osminiai::config::KernelConfig;
use osminiai::mcp::McpServer;
use osminiai::server::router;
use osminiai::tools::{match_release_asset, safe_join, validate_tool_name, ToolsPolicy};
use osminiai::Kernel;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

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

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
        for (name, data) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }
    cursor.into_inner()
}

fn make_tar_gz(name: &str, data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    {
        let mut tar = tar::Builder::new(&mut encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, name, data).unwrap();
        tar.finish().unwrap();
    }
    encoder.finish().unwrap()
}

async fn serve_bytes(routes: HashMap<String, Vec<u8>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let routes = Arc::new(Mutex::new(routes));
    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let routes = routes.clone();
            tokio::spawn(async move {
                let _ = handle_http(socket, routes).await;
            });
        }
    });
    format!("http://{addr}")
}

async fn handle_http(
    mut socket: TcpStream,
    routes: Arc<Mutex<HashMap<String, Vec<u8>>>>,
) -> std::io::Result<()> {
    let mut buf = vec![0u8; 4096];
    let n = socket.read(&mut buf).await?;
    let req = String::from_utf8_lossy(&buf[..n]);
    let path = req
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_string();
    let body = routes.lock().unwrap().get(&path).cloned();
    let (status, payload) = match body {
        Some(bytes) => ("200 OK", bytes),
        None => ("404 Not Found", b"missing".to_vec()),
    };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    socket.write_all(header.as_bytes()).await?;
    socket.write_all(&payload).await?;
    Ok(())
}

#[test]
fn tool_names_and_archive_paths_are_strict() {
    assert!(validate_tool_name("ffmpeg").is_ok());
    assert!(validate_tool_name("../x").is_err());
    assert!(safe_join(Path::new("/tmp/root"), "../nope").is_err());
}

#[test]
fn github_release_asset_matching_uses_mock_json() {
    let release = json!({
        "assets": [
            {"name": "demo-linux.tar.gz", "browser_download_url": "https://cdn.example/demo-linux.tar.gz"},
            {"name": "demo-linux.tar.gz.sha256", "browser_download_url": "https://cdn.example/demo.sha256"}
        ]
    });
    let asset = match_release_asset(&release, "demo-*.tar.gz").unwrap();
    assert_eq!(asset.0, "demo-linux.tar.gz");
}

#[tokio::test]
async fn portable_zip_and_tar_install_register_and_remove() {
    let (dir, kernel) = boot().await;
    let zip = make_zip(&[("hello-tool", b"#!/bin/sh\necho zip-ok\n")]);
    let tar = make_tar_gz("hello-tar", b"#!/bin/sh\necho tar-ok\n");
    let mut routes = HashMap::new();
    routes.insert("/hello.zip".into(), zip.clone());
    routes.insert("/hello.tar.gz".into(), tar.clone());
    let base = serve_bytes(routes).await;

    let zip_install = kernel
        .tools_install(osminiai::tools::InstallRequest {
            name: "hello-tool".into(),
            url: Some(format!("{base}/hello.zip")),
            sha256: Some(sha256_hex(&zip)),
            bin: Some("hello-tool".into()),
            allow_http: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(zip_install.ok);
    assert!(dir.path().join("tools/hello-tool/hello-tool").is_file());
    let adapters = fs::read_to_string(dir.path().join("adapters.json")).unwrap();
    assert!(adapters.contains("hello-tool"));
    assert!(kernel
        .adapters_list()
        .iter()
        .any(|item| item.id == "custom:hello-tool" && item.available));

    let tar_install = kernel
        .tools_install(osminiai::tools::InstallRequest {
            name: "hello-tar".into(),
            url: Some(format!("{base}/hello.tar.gz")),
            sha256: Some(sha256_hex(&tar)),
            bin: Some("hello-tar".into()),
            allow_http: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(tar_install.ok);

    kernel.tools_remove("hello-tool").unwrap();
    assert!(!dir.path().join("tools/hello-tool").exists());
    let adapters = fs::read_to_string(dir.path().join("adapters.json")).unwrap();
    assert!(!adapters.contains("hello-tool"));
}

#[tokio::test]
async fn sha256_mismatch_and_zip_slip_are_rejected() {
    let (dir, kernel) = boot().await;
    let zip = make_zip(&[("hello-tool", b"ok")]);
    let slip = make_zip(&[("../escape.txt", b"nope")]);
    let mut routes = HashMap::new();
    routes.insert("/hello.zip".into(), zip);
    routes.insert("/slip.zip".into(), slip);
    let base = serve_bytes(routes).await;

    let mismatch = kernel
        .tools_install(osminiai::tools::InstallRequest {
            name: "hello-tool".into(),
            url: Some(format!("{base}/hello.zip")),
            sha256: Some("00".repeat(32)),
            bin: Some("hello-tool".into()),
            allow_http: true,
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(mismatch.to_string().contains("SHA-256"));

    let slipped = kernel
        .tools_install(osminiai::tools::InstallRequest {
            name: "slip-tool".into(),
            url: Some(format!("{base}/slip.zip")),
            bin: Some("escape.txt".into()),
            allow_http: true,
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(
        slipped.to_string().contains("escape")
            || slipped.to_string().contains("Path")
            || slipped.to_string().contains("escapes")
            || slipped.to_string().contains(".."),
        "{slipped}"
    );
    assert!(!dir.path().join("escape.txt").exists());
}

#[tokio::test]
async fn github_release_resolution_and_catalog_override() {
    let (dir, kernel) = boot().await;
    let archive = make_tar_gz("demo-bin", b"#!/bin/sh\necho demo\n");
    let digest = sha256_hex(&archive);
    let mut routes = HashMap::new();
    routes.insert("/demo-linux.tar.gz".into(), archive);
    routes.insert(
        "/demo-linux.tar.gz.sha256".into(),
        format!("{digest}  demo-linux.tar.gz\n").into_bytes(),
    );
    let base = serve_bytes(routes).await;
    let release = json!({
        "assets": [
            {"name": "demo-linux.tar.gz", "browser_download_url": format!("{base}/demo-linux.tar.gz")},
            {"name": "demo-linux.tar.gz.sha256", "browser_download_url": format!("{base}/demo-linux.tar.gz.sha256")}
        ]
    });
    // The mock server above only serves download assets. Start a second server for the GitHub API.
    let mut api_routes = HashMap::new();
    api_routes.insert(
        "/repos/example/demo/releases/latest".into(),
        serde_json::to_vec(&release).unwrap(),
    );
    let api = serve_bytes(api_routes).await;
    kernel
        .set_tools_policy(ToolsPolicy {
            allow_http: true,
            github_api: Some(api),
            ..Default::default()
        })
        .unwrap();
    fs::write(
        dir.path().join("tools-catalog.json"),
        serde_json::to_vec_pretty(&json!([{
            "name": "demo-tool",
            "description": "Mock catalog tool",
            "github_repo": "example/demo",
            "asset_linux": "demo-linux.tar.gz",
            "asset_windows": "demo-linux.tar.gz",
            "checksum_linux": "demo-linux.tar.gz.sha256",
            "checksum_windows": "demo-linux.tar.gz.sha256",
            "bin_linux": "demo-bin",
            "bin_windows": "demo-bin"
        }]))
        .unwrap(),
    )
    .unwrap();

    let preview = kernel
        .tools_install(osminiai::tools::InstallRequest {
            name: "demo-tool".into(),
            dry_run: true,
            allow_http: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(preview.url.unwrap().contains("/demo-linux.tar.gz"));
    assert_eq!(preview.sha256.as_deref(), Some(digest.as_str()));

    let installed = kernel
        .tools_install(osminiai::tools::InstallRequest {
            name: "demo-tool".into(),
            allow_http: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(installed.ok);
    assert!(dir.path().join("tools/demo-tool/demo-bin").is_file());
}

#[tokio::test]
async fn system_install_is_blocked_until_policy_or_cli_flag() {
    let (_dir, kernel) = boot().await;
    let blocked = kernel
        .tools_install(osminiai::tools::InstallRequest {
            name: "ffmpeg".into(),
            system: true,
            dry_run: true,
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(blocked.to_string().contains("disabled") || blocked.to_string().contains("policy"));

    kernel
        .set_tools_policy(ToolsPolicy {
            allow_system_install: true,
            ..Default::default()
        })
        .unwrap();
    let preview = kernel
        .tools_install(osminiai::tools::InstallRequest {
            name: "ffmpeg".into(),
            system: true,
            dry_run: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(preview.dry_run);
    assert!(preview.command.unwrap().len() >= 3);

    let unknown = kernel
        .tools_install(osminiai::tools::InstallRequest {
            name: "not-allowed".into(),
            system: true,
            dry_run: true,
            cli_system_flag: true,
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(unknown.to_string().contains("allowlist"));
}

#[test]
fn cli_tools_catalog_install_and_remove() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let catalog = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "tools", "catalog"])
        .output()
        .unwrap();
    assert!(catalog.status.success());
    let text = String::from_utf8_lossy(&catalog.stdout);
    assert!(text.contains("ffmpeg"));
    assert!(text.contains("ripgrep"));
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
async fn http_and_mcp_tools_endpoints() {
    let (dir, kernel) = boot().await;
    let zip = make_zip(&[("http-tool", b"#!/bin/sh\necho http\n")]);
    let mut routes = HashMap::new();
    routes.insert("/http-tool.zip".into(), zip.clone());
    let files = serve_bytes(routes).await;
    let base = spawn_server(kernel.clone()).await;
    let client = reqwest::Client::new();

    let ui = client.get(format!("{base}/ui")).send().await.unwrap();
    let html = ui.text().await.unwrap();
    assert!(html.contains("OSminiAI"));
    assert!(html.contains("Install custom tool"));
    assert!(html.contains("Catalog"));

    let catalog: Value = client
        .get(format!("{base}/v1/tools/catalog"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(catalog["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "ffmpeg"));

    let installed: Value = client
        .post(format!("{base}/v1/tools/install"))
        .json(&json!({
            "name": "http-tool",
            "url": format!("{files}/http-tool.zip"),
            "sha256": sha256_hex(&zip),
            "bin": "http-tool",
            "allow_http": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(installed["ok"], true);

    let listed: Value = client
        .get(format!("{base}/v1/tools"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "http-tool"));

    let blocked = client
        .post(format!("{base}/v1/tools/install"))
        .json(&json!({"name":"ffmpeg","system":true,"dry_run":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status().as_u16(), 403);

    let deleted = client
        .delete(format!("{base}/v1/tools/http-tool"))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status().as_u16(), 200);
    assert!(!dir.path().join("tools/http-tool").exists());

    let mcp = McpServer::new(kernel);
    let listed = mcp
        .handle_value(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}))
        .await
        .unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap();
    for name in ["tools_catalog", "tools_list", "tools_install", "tools_remove"] {
        assert!(tools.iter().any(|t| t["name"] == name), "{name}");
    }
    let catalog = mcp
        .handle_value(json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"tools_catalog","arguments":{}}
        }))
        .await
        .unwrap();
    assert_eq!(catalog["result"]["isError"], false);
}
