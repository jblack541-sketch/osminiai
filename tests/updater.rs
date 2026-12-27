use osminiai::updater::{
    extract_osminiai_binary, fetch_latest_release, parse_sha256sums, platform_asset_name,
    sha256_hex, verify_archive_sha256, write_tar_gz_with_binary, write_zip_with_binary,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::process::Command;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_osminiai")
}

struct MockRelease {
    latest: Vec<u8>,
    files: HashMap<String, Vec<u8>>,
}

async fn handle_mock(mut stream: TcpStream, state: Arc<Mutex<MockRelease>>) -> std::io::Result<()> {
    let mut buf = vec![0u8; 4096];
    let n = stream.read(&mut buf).await?;
    let request = String::from_utf8_lossy(&buf[..n]);
    let path = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_string();
    let (status, body, content_type) = {
        let state = state.lock().unwrap();
        if path == "/repos/jblack541-sketch/osminiai/releases/latest" {
            (200, state.latest.clone(), "application/json")
        } else if let Some(bytes) = state.files.get(&path) {
            (200, bytes.clone(), "application/octet-stream")
        } else {
            (404, b"missing".to_vec(), "text/plain")
        }
    };
    let header = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&body).await?;
    Ok(())
}

fn release_json(base: &str, version: &str, asset: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "tag_name": format!("v{version}"),
        "assets": [
            {"name": asset, "browser_download_url": format!("{base}/files/{asset}")},
            {"name": "SHA256SUMS.txt", "browser_download_url": format!("{base}/files/SHA256SUMS.txt")}
        ]
    }))
    .unwrap()
}

fn host_archive(dir: &std::path::Path, version: &str) -> (String, Vec<u8>) {
    let asset = platform_asset_name(version).unwrap();
    let path = dir.join(&asset);
    if asset.ends_with(".zip") {
        write_zip_with_binary(&path, "osminiai.exe", b"updated-windows-binary").unwrap();
    } else {
        write_tar_gz_with_binary(&path, "osminiai", b"updated-linux-binary").unwrap();
    }
    (asset, fs::read(path).unwrap())
}

#[tokio::test]
async fn mock_http_release_check_resolves_newer_version() {
    let dir = tempdir().unwrap();
    let version = "9.9.9";
    let (asset, archive) = host_archive(dir.path(), version);
    let digest = sha256_hex(&archive);
    let sums = format!("{digest}  {asset}\n");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let live = format!("http://{addr}");
    let latest = release_json(&live, version, &asset);
    let mut files = HashMap::new();
    files.insert(format!("/files/{asset}"), archive);
    files.insert("/files/SHA256SUMS.txt".into(), sums.into_bytes());
    let state = Arc::new(Mutex::new(MockRelease { latest, files }));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let state = state.clone();
            tokio::spawn(async move {
                let _ = handle_mock(stream, state).await;
            });
        }
    });

    let info = fetch_latest_release(&format!(
        "{live}/repos/jblack541-sketch/osminiai/releases/latest"
    ))
    .await
    .unwrap();
    assert_eq!(info.version, version);
    assert!(info.newer);
    assert_eq!(info.asset_name, asset);
    let sums = reqwest::get(&info.checksums_url)
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let expected = parse_sha256sums(&sums, &info.asset_name).unwrap();
    let bytes = reqwest::get(&info.asset_url)
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    verify_archive_sha256(&bytes, &expected).unwrap();
    let archive_path = dir.path().join(&info.asset_name);
    fs::write(&archive_path, &bytes).unwrap();
    let extracted = extract_osminiai_binary(&archive_path, &dir.path().join("extract")).unwrap();
    let payload = fs::read(extracted).unwrap();
    assert!(payload == b"updated-linux-binary" || payload == b"updated-windows-binary");
}

#[tokio::test]
async fn sha256_mismatch_is_rejected_before_install() {
    let bytes = b"tampered-archive";
    let err = verify_archive_sha256(
        bytes,
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    )
    .unwrap_err();
    assert!(err.to_string().contains("SHA256SUMS.txt"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_update_check_uses_mock_release_server() {
    let dir = tempdir().unwrap();
    let version = "9.9.9";
    let (asset, archive) = host_archive(dir.path(), version);
    let digest = sha256_hex(&archive);
    let sums = format!("{digest}  {asset}\n");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let latest = release_json(&base, version, &asset);
    let mut files = HashMap::new();
    files.insert(format!("/files/{asset}"), archive);
    files.insert("/files/SHA256SUMS.txt".into(), sums.into_bytes());
    let state = Arc::new(Mutex::new(MockRelease { latest, files }));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let state = state.clone();
            tokio::spawn(async move {
                let _ = handle_mock(stream, state).await;
            });
        }
    });

    let output = Command::new(bin())
        .env("OSMINIAI_UPDATE_API", &base)
        .args(["--home", dir.path().to_str().unwrap(), "update", "--check"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("9.9.9"), "{stdout}");
    assert!(
        stdout.contains("newer") || stdout.contains("available"),
        "{stdout}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_update_installs_verified_archive_into_target_override() {
    let dir = tempdir().unwrap();
    let version = "9.9.9";
    let (asset, archive) = host_archive(dir.path(), version);
    let digest = sha256_hex(&archive);
    let sums = format!("{digest}  {asset}\n");
    let target = dir.path().join(if cfg!(windows) {
        "osminiai.exe"
    } else {
        "osminiai-target"
    });
    fs::write(&target, b"old-program").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let latest = release_json(&base, version, &asset);
    let mut files = HashMap::new();
    files.insert(format!("/files/{asset}"), archive);
    files.insert("/files/SHA256SUMS.txt".into(), sums.into_bytes());
    let state = Arc::new(Mutex::new(MockRelease { latest, files }));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let state = state.clone();
            tokio::spawn(async move {
                let _ = handle_mock(stream, state).await;
            });
        }
    });

    let output = Command::new(bin())
        .env("OSMINIAI_UPDATE_API", &base)
        .env("OSMINIAI_UPDATE_TARGET", target.to_str().unwrap())
        .args(["--home", dir.path().to_str().unwrap(), "update"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let installed = fs::read(&target).unwrap();
    assert!(
        installed == b"updated-linux-binary" || installed == b"updated-windows-binary",
        "installed bytes were {:?}",
        String::from_utf8_lossy(&installed)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_update_aborts_on_checksum_mismatch() {
    let dir = tempdir().unwrap();
    let version = "9.9.9";
    let (asset, archive) = host_archive(dir.path(), version);
    let sums = format!(
        "{}  {asset}\n",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    let target = dir.path().join("osminiai-target");
    fs::write(&target, b"old-program").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let latest = release_json(&base, version, &asset);
    let mut files = HashMap::new();
    files.insert(format!("/files/{asset}"), archive);
    files.insert("/files/SHA256SUMS.txt".into(), sums.into_bytes());
    let state = Arc::new(Mutex::new(MockRelease { latest, files }));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let state = state.clone();
            tokio::spawn(async move {
                let _ = handle_mock(stream, state).await;
            });
        }
    });

    let output = Command::new(bin())
        .env("OSMINIAI_UPDATE_API", &base)
        .env("OSMINIAI_UPDATE_TARGET", target.to_str().unwrap())
        .args(["--home", dir.path().to_str().unwrap(), "update"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stderr.contains("SHA256SUMS.txt") || stdout.contains("SHA256SUMS.txt"),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert_eq!(fs::read(&target).unwrap(), b"old-program");
}

#[tokio::test]
async fn dashboard_update_check_and_status_endpoints() {
    let dir = tempdir().unwrap();
    let version = "9.9.9";
    let (asset, archive) = host_archive(dir.path(), version);
    let digest = sha256_hex(&archive);
    let sums = format!("{digest}  {asset}\n");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock = format!("http://{addr}");
    let latest = release_json(&mock, version, &asset);
    let mut files = HashMap::new();
    files.insert(format!("/files/{asset}"), archive);
    files.insert("/files/SHA256SUMS.txt".into(), sums.into_bytes());
    let state = Arc::new(Mutex::new(MockRelease { latest, files }));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let state = state.clone();
            tokio::spawn(async move {
                let _ = handle_mock(stream, state).await;
            });
        }
    });

    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let mut cfg = osminiai::config::KernelConfig::new(home);
    cfg.memory_only = true;
    let kernel = osminiai::Kernel::boot(cfg).await.unwrap();
    let dash_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dash_addr = dash_listener.local_addr().unwrap();
    let app = osminiai::server::router(kernel);
    tokio::spawn(async move {
        axum::serve(dash_listener, app).await.unwrap();
    });
    let base = format!("http://{dash_addr}");

    std::env::set_var("OSMINIAI_UPDATE_API", &mock);
    let status = reqwest::get(format!("{base}/api/update/status"))
        .await
        .unwrap();
    assert_eq!(status.status().as_u16(), 200);
    let body: Value = status.json().await.unwrap();
    assert_eq!(body["current_version"], env!("CARGO_PKG_VERSION"));

    let checked = reqwest::Client::new()
        .post(format!("{base}/api/update/check"))
        .send()
        .await
        .unwrap();
    assert_eq!(checked.status().as_u16(), 200);
    let checked: Value = checked.json().await.unwrap();
    assert_eq!(checked["latest_version"], "9.9.9");
    assert_eq!(checked["update_available"], true);
    std::env::remove_var("OSMINIAI_UPDATE_API");
}

#[test]
fn cli_help_lists_update_command_and_flag() {
    let help = Command::new(bin()).args(["--help"]).output().unwrap();
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("update"), "{stdout}");
    assert!(stdout.contains("--no-update-check"), "{stdout}");

    let update_help = Command::new(bin())
        .args(["update", "--help"])
        .output()
        .unwrap();
    assert!(update_help.status.success());
    let update_out = String::from_utf8_lossy(&update_help.stdout);
    assert!(update_out.contains("--check"), "{update_out}");
}
