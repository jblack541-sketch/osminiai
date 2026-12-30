use osminiai::config::KernelConfig;
use osminiai::mcp::McpServer;
use osminiai::server::router;
use osminiai::tools::{
    extract_archive, match_release_asset, resolve_portable_download, safe_join, validate_tool_name,
    ToolOs, ToolsPolicy,
};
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

fn make_tar(name: &str, data: &[u8]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(&mut header, name, data).unwrap();
    tar.finish().unwrap();
    tar.into_inner().unwrap()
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

fn make_tar_xz(name: &str, data: &[u8]) -> Vec<u8> {
    let tar = make_tar(name, data);
    let mut compressed = Vec::new();
    lzma_rs::xz_compress(&mut std::io::Cursor::new(tar), &mut compressed).unwrap();
    compressed
}

fn make_7z(name: &str, data: &[u8]) -> Vec<u8> {
    let dir = tempdir().unwrap();
    let payload = dir.path().join("payload");
    fs::create_dir_all(&payload).unwrap();
    fs::write(payload.join(name), data).unwrap();
    let archive = dir.path().join("out.7z");
    sevenz_rust::compress_to_path(&payload, &archive).unwrap();
    fs::read(archive).unwrap()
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
fn extracts_zip_tar_gz_tar_xz_and_7z_archives() {
    let dir = tempdir().unwrap();
    let zip_path = dir.path().join("tool.zip");
    fs::write(&zip_path, make_zip(&[("hello-zip", b"zip-ok")])).unwrap();
    let zip_dest = dir.path().join("zip-out");
    fs::create_dir_all(&zip_dest).unwrap();
    extract_archive(&zip_path, &zip_dest, "hello-zip").unwrap();
    assert_eq!(fs::read(zip_dest.join("hello-zip")).unwrap(), b"zip-ok");

    let gz_path = dir.path().join("tool.tar.gz");
    fs::write(&gz_path, make_tar_gz("hello-gz", b"gz-ok")).unwrap();
    let gz_dest = dir.path().join("gz-out");
    fs::create_dir_all(&gz_dest).unwrap();
    extract_archive(&gz_path, &gz_dest, "hello-gz").unwrap();
    assert_eq!(fs::read(gz_dest.join("hello-gz")).unwrap(), b"gz-ok");

    let xz_path = dir.path().join("tool.tar.xz");
    fs::write(&xz_path, make_tar_xz("hello-xz", b"xz-ok")).unwrap();
    let xz_dest = dir.path().join("xz-out");
    fs::create_dir_all(&xz_dest).unwrap();
    extract_archive(&xz_path, &xz_dest, "hello-xz").unwrap();
    assert_eq!(fs::read(xz_dest.join("hello-xz")).unwrap(), b"xz-ok");

    let seven_path = dir.path().join("tool.7z");
    fs::write(&seven_path, make_7z("hello-7z", b"7z-ok")).unwrap();
    let seven_dest = dir.path().join("seven-out");
    fs::create_dir_all(&seven_dest).unwrap();
    extract_archive(&seven_path, &seven_dest, "hello-7z").unwrap();
    let extracted = walkdir_find(&seven_dest, "hello-7z");
    assert_eq!(fs::read(extracted).unwrap(), b"7z-ok");
}

fn walkdir_find(root: &Path, name: &str) -> std::path::PathBuf {
    for entry in walkdir_simple(root) {
        if entry.file_name().and_then(|s| s.to_str()) == Some(name) {
            return entry;
        }
    }
    panic!("missing {name} under {}", root.display());
}

fn walkdir_simple(root: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out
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

    let xz = make_tar_xz("hello-xz", b"#!/bin/sh\necho xz-ok\n");
    let mut xz_routes = HashMap::new();
    xz_routes.insert("/hello.tar.xz".into(), xz.clone());
    let xz_base = serve_bytes(xz_routes).await;
    let xz_install = kernel
        .tools_install(osminiai::tools::InstallRequest {
            name: "hello-xz".into(),
            url: Some(format!("{xz_base}/hello.tar.xz")),
            sha256: Some(sha256_hex(&xz)),
            bin: Some("hello-xz".into()),
            allow_http: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(xz_install.ok);
    assert!(dir.path().join("tools/hello-xz/hello-xz").is_file());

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

fn mock_release(assets: &[(&str, &str)]) -> Vec<u8> {
    let items: Vec<Value> = assets
        .iter()
        .map(|(name, url)| json!({"name": name, "browser_download_url": url}))
        .collect();
    serde_json::to_vec(&json!({ "assets": items })).unwrap()
}

#[tokio::test]
async fn catalog_resolution_covers_ffmpeg_node_jq_and_ytdlp_on_linux_and_windows() {
    let dir = tempdir().unwrap();
    let home = dir.path().to_path_buf();
    fs::create_dir_all(&home).unwrap();

    let ffmpeg_linux = "ffmpeg-master-latest-linux64-gpl.tar.xz";
    let ffmpeg_windows = "ffmpeg-master-latest-win64-gpl.zip";
    let jq_linux = "jq-linux-amd64";
    let jq_windows = "jq-windows-amd64.exe";
    let ytdlp_linux = "yt-dlp_linux";
    let ytdlp_windows = "yt-dlp.exe";
    let node_version = "v26.15.1";
    let node_linux = format!("node-{node_version}-linux-x64.tar.gz");
    let node_windows = format!("node-{node_version}-win-x64.zip");

    let mut checksum_routes = HashMap::new();
    checksum_routes.insert(
        "/checksums.sha256".into(),
        format!(
            "{}  {ffmpeg_linux}\n{}  {ffmpeg_windows}\n",
            "aa".repeat(32),
            "bb".repeat(32)
        )
        .into_bytes(),
    );
    checksum_routes.insert(
        "/sha256sum.txt".into(),
        format!(
            "{}  {jq_linux}\n{}  {jq_windows}\n",
            "cc".repeat(32),
            "dd".repeat(32)
        )
        .into_bytes(),
    );
    checksum_routes.insert(
        "/SHA2-256SUMS".into(),
        format!(
            "{}  {ytdlp_linux}\n{}  {ytdlp_windows}\n",
            "ee".repeat(32),
            "ff".repeat(32)
        )
        .into_bytes(),
    );
    checksum_routes.insert(
        "/index.json".into(),
        serde_json::to_vec(&json!([
            {"version":"v27.0.0","lts":false,"files":["linux-x64","win-x64-zip"]},
            {"version": node_version, "lts":"Lithium","files":["linux-x64","win-x64-zip"]}
        ]))
        .unwrap(),
    );
    checksum_routes.insert(
        format!("/{node_version}/SHASUMS256.txt"),
        format!(
            "{}  {node_linux}\n{}  {node_windows}\n",
            "11".repeat(32),
            "22".repeat(32)
        )
        .into_bytes(),
    );
    let files = serve_bytes(checksum_routes).await;

    // Point GitHub checksum asset URLs at the file server.
    let mut api_routes = HashMap::new();
    api_routes.insert(
        "/repos/FFmpeg-Builds/FFmpeg-Builds/releases/latest".into(),
        mock_release(&[
            (ffmpeg_linux, "https://cdn.example/ffmpeg-linux.tar.xz"),
            (ffmpeg_windows, "https://cdn.example/ffmpeg-win.zip"),
            ("checksums.sha256", &format!("{files}/checksums.sha256")),
        ]),
    );
    api_routes.insert(
        "/repos/jqlang/jq/releases/latest".into(),
        mock_release(&[
            (jq_linux, "https://cdn.example/jq-linux-amd64"),
            (jq_windows, "https://cdn.example/jq-windows-amd64.exe"),
            ("sha256sum.txt", &format!("{files}/sha256sum.txt")),
        ]),
    );
    api_routes.insert(
        "/repos/yt-dlp/yt-dlp/releases/latest".into(),
        mock_release(&[
            (ytdlp_linux, "https://cdn.example/yt-dlp_linux"),
            (ytdlp_windows, "https://cdn.example/yt-dlp.exe"),
            ("SHA2-256SUMS", &format!("{files}/SHA2-256SUMS")),
        ]),
    );
    let api = serve_bytes(api_routes).await;

    fs::write(
        home.join("tools-policy.json"),
        serde_json::to_vec_pretty(&ToolsPolicy {
            allow_http: true,
            github_api: Some(api.clone()),
            nodejs_dist: Some(files.clone()),
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();

    let ffmpeg_linux_resolved = resolve_portable_download(&home, "ffmpeg", ToolOs::LinuxX86_64)
        .await
        .unwrap();
    assert_eq!(ffmpeg_linux_resolved.asset, ffmpeg_linux);
    assert!(
        ffmpeg_linux_resolved.url.ends_with(ffmpeg_linux)
            || ffmpeg_linux_resolved.url.contains("ffmpeg-linux")
    );
    assert_eq!(
        ffmpeg_linux_resolved.sha256.as_deref(),
        Some("aa".repeat(32).as_str())
    );

    let ffmpeg_win = resolve_portable_download(&home, "ffmpeg", ToolOs::WindowsX86_64)
        .await
        .unwrap();
    assert_eq!(ffmpeg_win.asset, ffmpeg_windows);
    assert_eq!(ffmpeg_win.sha256.as_deref(), Some("bb".repeat(32).as_str()));

    let node_linux_resolved = resolve_portable_download(&home, "node", ToolOs::LinuxX86_64)
        .await
        .unwrap();
    assert_eq!(node_linux_resolved.asset, node_linux);
    assert_eq!(
        node_linux_resolved.url,
        format!("{files}/{node_version}/{node_linux}")
    );
    assert_eq!(
        node_linux_resolved.sha256.as_deref(),
        Some("11".repeat(32).as_str())
    );

    let node_win = resolve_portable_download(&home, "node", ToolOs::WindowsX86_64)
        .await
        .unwrap();
    assert_eq!(node_win.asset, node_windows);
    assert_eq!(
        node_win.url,
        format!("{files}/{node_version}/{node_windows}")
    );
    assert_eq!(node_win.sha256.as_deref(), Some("22".repeat(32).as_str()));

    let jq_linux_resolved = resolve_portable_download(&home, "jq", ToolOs::LinuxX86_64)
        .await
        .unwrap();
    assert_eq!(jq_linux_resolved.asset, jq_linux);
    let jq_win = resolve_portable_download(&home, "jq", ToolOs::WindowsX86_64)
        .await
        .unwrap();
    assert_eq!(jq_win.asset, jq_windows);

    let ytdlp_linux_resolved = resolve_portable_download(&home, "yt-dlp", ToolOs::LinuxX86_64)
        .await
        .unwrap();
    assert_eq!(ytdlp_linux_resolved.asset, ytdlp_linux);
    let ytdlp_win = resolve_portable_download(&home, "yt-dlp", ToolOs::WindowsX86_64)
        .await
        .unwrap();
    assert_eq!(ytdlp_win.asset, ytdlp_windows);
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
            "asset_linux_arm64": "demo-linux.tar.gz",
            "asset_windows": "demo-linux.tar.gz",
            "checksum_linux": "demo-linux.tar.gz.sha256",
            "checksum_linux_arm64": "demo-linux.tar.gz.sha256",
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

    let help = Command::new(bin())
        .args(["tools", "install", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("NAME"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_multi_tool_install_dry_run_and_execution() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let zip_a = make_zip(&[("tool-a", b"#!/bin/sh\necho a\n")]);
    let zip_b = make_zip(&[("tool-b", b"#!/bin/sh\necho b\n")]);
    let mut file_routes = HashMap::new();
    file_routes.insert("/tool-a.zip".into(), zip_a.clone());
    file_routes.insert("/tool-b.zip".into(), zip_b.clone());
    file_routes.insert(
        "/tool-a.zip.sha256".into(),
        format!("{}  tool-a.zip\n", sha256_hex(&zip_a)).into_bytes(),
    );
    file_routes.insert(
        "/tool-b.zip.sha256".into(),
        format!("{}  tool-b.zip\n", sha256_hex(&zip_b)).into_bytes(),
    );
    let files = serve_bytes(file_routes).await;
    let mut api_routes = HashMap::new();
    api_routes.insert(
        "/repos/example/tool-a/releases/latest".into(),
        mock_release(&[
            ("tool-a.zip", &format!("{files}/tool-a.zip")),
            ("tool-a.zip.sha256", &format!("{files}/tool-a.zip.sha256")),
        ]),
    );
    api_routes.insert(
        "/repos/example/tool-b/releases/latest".into(),
        mock_release(&[
            ("tool-b.zip", &format!("{files}/tool-b.zip")),
            ("tool-b.zip.sha256", &format!("{files}/tool-b.zip.sha256")),
        ]),
    );
    let api = serve_bytes(api_routes).await;
    fs::write(
        home.join("tools-policy.json"),
        serde_json::to_vec_pretty(&json!({
            "allow_http": true,
            "github_api": api
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        home.join("tools-catalog.json"),
        serde_json::to_vec_pretty(&json!([
            {
                "name": "tool-a",
                "github_repo": "example/tool-a",
                "asset_linux": "tool-a.zip",
                "asset_linux_arm64": "tool-a.zip",
                "asset_windows": "tool-a.zip",
                "checksum_linux": "tool-a.zip.sha256",
                "checksum_linux_arm64": "tool-a.zip.sha256",
                "checksum_windows": "tool-a.zip.sha256",
                "bin_linux": "tool-a",
                "bin_windows": "tool-a"
            },
            {
                "name": "tool-b",
                "github_repo": "example/tool-b",
                "asset_linux": "tool-b.zip",
                "asset_linux_arm64": "tool-b.zip",
                "asset_windows": "tool-b.zip",
                "checksum_linux": "tool-b.zip.sha256",
                "checksum_linux_arm64": "tool-b.zip.sha256",
                "checksum_windows": "tool-b.zip.sha256",
                "bin_linux": "tool-b",
                "bin_windows": "tool-b"
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    let dry = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "tools",
            "install",
            "tool-a",
            "tool-b",
            "--dry-run",
            "--allow-http",
        ])
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_text = String::from_utf8_lossy(&dry.stdout);
    assert!(dry_text.contains("tool-a: dry-run ok"), "{dry_text}");
    assert!(dry_text.contains("tool-b: dry-run ok"), "{dry_text}");
    assert!(dry_text.contains("summary: 2 ok, 0 failed"), "{dry_text}");
    assert!(!home.join("tools/tool-a").exists());

    let install = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "tools",
            "install",
            "tool-a",
            "tool-b",
            "--allow-http",
        ])
        .output()
        .unwrap();
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    let install_text = String::from_utf8_lossy(&install.stdout);
    assert!(install_text.contains("tool-a: ok"), "{install_text}");
    assert!(install_text.contains("tool-b: ok"), "{install_text}");
    assert!(home.join("tools/tool-a/tool-a").is_file());
    assert!(home.join("tools/tool-b/tool-b").is_file());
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
    for name in [
        "tools_catalog",
        "tools_list",
        "tools_install",
        "tools_remove",
    ] {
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

#[tokio::test]
async fn linux_arm64_catalog_resolves_arm64_assets_and_refuses_blender() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();

    let node_version = "v26.15.1";
    let node_arm64 = format!("node-{node_version}-linux-arm64.tar.gz");
    let ffmpeg_arm64 = "ffmpeg-master-latest-linuxarm64-gpl.tar.xz";
    let uv_arm64 = "uv-aarch64-unknown-linux-gnu.tar.gz";
    let jq_arm64 = "jq-linux-arm64";
    let rg_arm64 = "ripgrep-16.0.0-aarch64-unknown-linux-musl.tar.gz";
    let ytdlp_arm64 = "yt-dlp_linux_aarch64";
    let im_arm64 = "ImageMagick-7.1.2-39-portable-Q16-HDRI-linux-arm64.tar.xz";

    let mut file_routes = HashMap::new();
    file_routes.insert(
        "/index.json".into(),
        serde_json::to_vec(&json!([
            {"version": node_version, "lts": "Lithium", "files": ["linux-x64", "linux-arm64", "win-x64-zip"]}
        ]))
        .unwrap(),
    );
    file_routes.insert(
        format!("/{node_version}/SHASUMS256.txt"),
        format!("{}  {node_arm64}\n", "33".repeat(32)).into_bytes(),
    );
    file_routes.insert(
        "/ffmpeg-checksums.sha256".into(),
        format!("{}  {ffmpeg_arm64}\n", "44".repeat(32)).into_bytes(),
    );
    file_routes.insert(
        "/uv.sha256".into(),
        format!("{}  {uv_arm64}\n", "55".repeat(32)).into_bytes(),
    );
    file_routes.insert(
        "/jq-sha256sum.txt".into(),
        format!("{}  {jq_arm64}\n", "66".repeat(32)).into_bytes(),
    );
    file_routes.insert(
        "/rg.sha256".into(),
        format!("{}  {rg_arm64}\n", "77".repeat(32)).into_bytes(),
    );
    file_routes.insert(
        "/ytdlp-SHA2-256SUMS".into(),
        format!("{}  {ytdlp_arm64}\n", "88".repeat(32)).into_bytes(),
    );
    let files = serve_bytes(file_routes).await;

    let mut api_routes = HashMap::new();
    api_routes.insert(
        "/repos/FFmpeg-Builds/FFmpeg-Builds/releases/latest".into(),
        serde_json::to_vec(&json!({"assets": [
            {"name": ffmpeg_arm64, "browser_download_url": format!("{files}/{ffmpeg_arm64}")},
            {"name": "checksums.sha256", "browser_download_url": format!("{files}/ffmpeg-checksums.sha256")}
        ]})).unwrap(),
    );
    api_routes.insert(
        "/repos/astral-sh/uv/releases/latest".into(),
        serde_json::to_vec(&json!({"assets": [
            {"name": uv_arm64, "browser_download_url": format!("{files}/{uv_arm64}")},
            {"name": format!("{uv_arm64}.sha256"), "browser_download_url": format!("{files}/uv.sha256")}
        ]})).unwrap(),
    );
    api_routes.insert(
        "/repos/jqlang/jq/releases/latest".into(),
        serde_json::to_vec(&json!({"assets": [
            {"name": jq_arm64, "browser_download_url": format!("{files}/{jq_arm64}")},
            {"name": "sha256sum.txt", "browser_download_url": format!("{files}/jq-sha256sum.txt")}
        ]})).unwrap(),
    );
    api_routes.insert(
        "/repos/BurntSushi/ripgrep/releases/latest".into(),
        serde_json::to_vec(&json!({"assets": [
            {"name": rg_arm64, "browser_download_url": format!("{files}/{rg_arm64}")},
            {"name": format!("{rg_arm64}.sha256"), "browser_download_url": format!("{files}/rg.sha256")}
        ]})).unwrap(),
    );
    api_routes.insert(
        "/repos/yt-dlp/yt-dlp/releases/latest".into(),
        serde_json::to_vec(&json!({"assets": [
            {"name": ytdlp_arm64, "browser_download_url": format!("{files}/{ytdlp_arm64}")},
            {"name": "SHA2-256SUMS", "browser_download_url": format!("{files}/ytdlp-SHA2-256SUMS")}
        ]})).unwrap(),
    );
    api_routes.insert(
        "/repos/ImageMagick/ImageMagick/releases/latest".into(),
        serde_json::to_vec(&json!({"assets": [
            {"name": im_arm64, "browser_download_url": format!("{files}/{im_arm64}")}
        ]})).unwrap(),
    );
    let api = serve_bytes(api_routes).await;

    fs::write(
        home.join("tools-policy.json"),
        serde_json::to_vec_pretty(&ToolsPolicy {
            allow_http: true,
            github_api: Some(api),
            nodejs_dist: Some(files),
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();

    for (name, expected_asset) in [
        ("ffmpeg", ffmpeg_arm64),
        ("uv", uv_arm64),
        ("node", node_arm64.as_str()),
        ("jq", jq_arm64),
        ("ripgrep", rg_arm64),
        ("yt-dlp", ytdlp_arm64),
        ("imagemagick", im_arm64),
    ] {
        let resolved = resolve_portable_download(&home, name, ToolOs::LinuxArm64)
            .await
            .unwrap_or_else(|e| panic!("resolve {name} on linux-arm64 failed: {e}"));
        assert_eq!(resolved.os, "linux-arm64");
        assert_eq!(resolved.asset, expected_asset);
    }

    let blender_err = resolve_portable_download(&home, "blender", ToolOs::LinuxArm64)
        .await
        .unwrap_err()
        .to_string();
    assert!(blender_err.contains("Linux ARM64"), "unexpected error: {blender_err}");
}
