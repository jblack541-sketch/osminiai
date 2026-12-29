use osminiai::config::KernelConfig;
use osminiai::server::router;
use osminiai::Kernel;
use serde_json::{json, Value};
use std::io::{Cursor, Read, Write};
use tempfile::tempdir;
use tokio::net::TcpListener;

async fn boot_server() -> (tempfile::TempDir, Kernel, String) {
    let dir = tempdir().unwrap();
    let mut cfg = KernelConfig::new(dir.path().to_path_buf());
    cfg.memory_only = true;
    cfg.workers = 2;
    let kernel = Kernel::boot(cfg).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(kernel.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (dir, kernel, format!("http://{addr}"))
}

fn workspace_dir(kernel: &Kernel) -> std::path::PathBuf {
    kernel
        .session(kernel.default_session())
        .unwrap()
        .vfs
        .workspace()
        .to_path_buf()
}

fn encode_source(v: Value) -> String {
    percent_encoding::utf8_percent_encode(&v.to_string(), percent_encoding::NON_ALPHANUMERIC)
        .to_string()
}

#[tokio::test]
async fn byte_for_byte_downloads_for_text_png_mp4_zip_and_glb() {
    let (_dir, kernel, base) = boot_server().await;
    let ws = workspace_dir(&kernel);

    // Build realistic samples for each format: text, PNG, MP4, ZIP, GLB
    let text_bytes = b"Hello OSminiAI\nLine 2\nUTF-8: \xE6\x97\xA5\xE6\x9C\xAC\xE8\xAA\x9E\n".to_vec();

    // Valid minimal PNG (1x1 RGBA)
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 1, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&[255, 0, 128, 255]).unwrap();
    }

    // Minimal MP4 ftyp + moov header bytes (binary with NULs)
    let mp4_bytes = vec![
        0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0x00, 0x00, 0x02,
        0x00, b'i', b's', b'o', b'm', b'm', b'p', b'4', b'1', 0x00, 0x00, 0x00, 0x08, b'm', b'd',
        b'a', b't',
    ];

    // Valid ZIP file
    let mut zip_bytes = Vec::new();
    {
        let mut zw = zip::ZipWriter::new(Cursor::new(&mut zip_bytes));
        zw.start_file("inside.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zw.write_all(b"zipped payload").unwrap();
        zw.finish().unwrap();
    }

    // Minimal binary glTF (.glb) header: magic "glTF", version 2, length 20 + chunk
    let glb_bytes = vec![
        b'g', b'l', b'T', b'F', 2, 0, 0, 0, 28, 0, 0, 0, 8, 0, 0, 0, b'J', b'S', b'O', b'N', b'{',
        b'}', b' ', b' ', 0, 0, 0, 0,
    ];

    let samples: [(&str, Vec<u8>); 5] = [
        ("samples/note.txt", text_bytes),
        ("samples/pixel.png", png_bytes),
        ("samples/clip.mp4", mp4_bytes),
        ("samples/archive.zip", zip_bytes),
        ("samples/model.glb", glb_bytes),
    ];

    std::fs::create_dir_all(ws.join("samples")).unwrap();
    let client = reqwest::Client::new();

    for (path, expected) in &samples {
        std::fs::write(ws.join(path), expected).unwrap();
        let src = encode_source(json!({"kind": "workspace", "paths": [path]}));
        let res = client
            .get(format!("{base}/api/share/download?source={src}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200, "{path}");
        assert_eq!(
            res.headers().get("content-type").unwrap(),
            "application/octet-stream"
        );
        assert_eq!(res.headers().get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(
            res.headers().get("content-security-policy").unwrap(),
            "default-src 'none'; sandbox"
        );
        assert_eq!(res.headers().get("cache-control").unwrap(), "no-store");
        let got = res.bytes().await.unwrap();
        assert_eq!(got.as_ref(), expected.as_slice(), "byte mismatch for {path}");
    }
}

#[tokio::test]
async fn odd_and_non_english_filenames_use_rfc5987_disposition() {
    let (_dir, kernel, base) = boot_server().await;
    let ws = workspace_dir(&kernel);
    let client = reqwest::Client::new();

    let cases = [
        ("日本語のメモ.txt", "%E6%97%A5%E6%9C%AC%E8%AA%9E%E3%81%AE%E3%83%A1%E3%83%A2.txt"),
        ("café (final); v2.md", "caf%C3%A9%20%28final%29%3B%20v2.md"),
        ("резюме_2026.txt", "%D1%80%D0%B5%D0%B7%D1%8E%D0%BC%D0%B5_2026.txt"),
    ];

    for (name, encoded_utf8) in cases {
        std::fs::write(ws.join(name), b"utf8 name test").unwrap();
        let src = encode_source(json!({"kind": "workspace", "paths": [name]}));
        let res = client
            .get(format!("{base}/api/share/download?source={src}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200, "{name}");
        let disp = res
            .headers()
            .get("content-disposition")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(disp.starts_with("attachment; filename=\""), "disp={disp}");
        assert!(
            disp.contains(&format!("filename*=UTF-8''{encoded_utf8}")),
            "expected {encoded_utf8} in {disp}"
        );
        assert_eq!(res.bytes().await.unwrap().as_ref(), b"utf8 name test");
    }
}

#[tokio::test]
async fn large_64_mib_file_streams_byte_for_byte() {
    let (_dir, kernel, base) = boot_server().await;
    let ws = workspace_dir(&kernel);
    let size: usize = 64 * 1024 * 1024;
    let pattern: Vec<u8> = (0u8..=255u8).cycle().take(65536).collect();
    let path = ws.join("large-64m.bin");
    {
        let mut f = std::fs::File::create(&path).unwrap();
        for _ in 0..(size / pattern.len()) {
            f.write_all(&pattern).unwrap();
        }
    }

    let client = reqwest::Client::new();
    let src = encode_source(json!({"kind": "workspace", "paths": ["large-64m.bin"]}));
    let mut res = client
        .get(format!("{base}/api/share/download?source={src}"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(
        res.headers().get("content-length").unwrap(),
        &size.to_string()
    );

    let mut total: usize = 0;
    while let Some(chunk) = res.chunk().await.unwrap() {
        for (i, &b) in chunk.iter().enumerate() {
            assert_eq!(b, ((total + i) % 256) as u8);
        }
        total += chunk.len();
    }
    assert_eq!(total, size);
}

#[tokio::test]
async fn save_never_overwrites_and_picks_next_free_name() {
    let (_dir, kernel, base) = boot_server().await;
    let ws = workspace_dir(&kernel);
    std::fs::write(ws.join("draft.md"), b"version one").unwrap();
    let client = reqwest::Client::new();

    let r1: Value = client
        .post(format!("{base}/api/share/save"))
        .json(&json!({"source": {"kind": "workspace", "paths": ["draft.md"]}, "name": "notes.md"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r1["saved_as"], "saved/notes.md");
    assert_eq!(r1["renamed"], false);

    // Change original and save again with same requested name -> must not overwrite
    std::fs::write(ws.join("draft.md"), b"version two").unwrap();
    let r2: Value = client
        .post(format!("{base}/api/share/save"))
        .json(&json!({"source": {"kind": "workspace", "paths": ["draft.md"]}, "name": "notes.md"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r2["saved_as"], "saved/notes (2).md");
    assert_eq!(r2["renamed"], true);

    std::fs::write(ws.join("draft.md"), b"version three").unwrap();
    let r3: Value = client
        .post(format!("{base}/api/share/save"))
        .json(&json!({"source": {"kind": "workspace", "paths": ["draft.md"]}, "name": "notes.md"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r3["saved_as"], "saved/notes (3).md");
    assert_eq!(r3["renamed"], true);

    assert_eq!(std::fs::read(ws.join("saved/notes.md")).unwrap(), b"version one");
    assert_eq!(std::fs::read(ws.join("saved/notes (2).md")).unwrap(), b"version two");
    assert_eq!(std::fs::read(ws.join("saved/notes (3).md")).unwrap(), b"version three");
}

#[tokio::test]
async fn folder_and_multi_file_zip_contents_match_originals() {
    let (_dir, kernel, base) = boot_server().await;
    let ws = workspace_dir(&kernel);
    std::fs::create_dir_all(ws.join("bundle/sub")).unwrap();
    std::fs::write(ws.join("bundle/a.txt"), b"alpha bytes").unwrap();
    std::fs::write(ws.join("bundle/sub/b.bin"), &[0, 1, 2, 250, 255]).unwrap();

    let client = reqwest::Client::new();
    let src = encode_source(json!({"kind": "workspace", "paths": ["bundle"]}));
    let res = client
        .get(format!("{base}/api/share/download?source={src}"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let disp = res.headers().get("content-disposition").unwrap().to_str().unwrap();
    assert!(disp.contains("bundle.zip"), "disp={disp}");
    let bytes = res.bytes().await.unwrap();

    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut a = Vec::new();
    archive.by_name("bundle/a.txt").unwrap().read_to_end(&mut a).unwrap();
    assert_eq!(a, b"alpha bytes");
    let mut b = Vec::new();
    archive.by_name("bundle/sub/b.bin").unwrap().read_to_end(&mut b).unwrap();
    assert_eq!(b, vec![0, 1, 2, 250, 255]);
}

#[tokio::test]
async fn hostile_html_and_svg_are_forced_download_nosniff_octet_stream() {
    let (_dir, kernel, base) = boot_server().await;
    let ws = workspace_dir(&kernel);
    std::fs::write(ws.join("evil.html"), b"<script>alert(1)</script>").unwrap();
    std::fs::write(ws.join("evil.svg"), b"<svg onload='alert(1)'></svg>").unwrap();

    let client = reqwest::Client::new();
    for name in ["evil.html", "evil.svg"] {
        let src = encode_source(json!({"kind": "workspace", "paths": [name]}));
        let res = client
            .get(format!("{base}/api/share/download?source={src}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.headers().get("content-type").unwrap(), "application/octet-stream");
        assert_eq!(res.headers().get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(
            res.headers().get("content-security-policy").unwrap(),
            "default-src 'none'; sandbox"
        );
        assert_eq!(res.headers().get("cache-control").unwrap(), "no-store");
        let disp = res.headers().get("content-disposition").unwrap().to_str().unwrap();
        assert!(disp.starts_with("attachment;"), "disp={disp}");
    }
}

#[tokio::test]
async fn traversal_symlinks_mounts_internal_files_and_auth_header_are_blocked() {
    let (dir, kernel, base) = boot_server().await;
    let ws = workspace_dir(&kernel);
    let client = reqwest::Client::new();

    let internal_paths = [
        "connection.json",
        "connection.json.bak",
        "private-secrets/a.txt",
        "team-client/cfg.json",
        "agents.json",
        "share-offers.json",
    ];
    for p in internal_paths {
        let full = ws.join(p);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(full, b"internal").unwrap();
    }

    let outside = dir.path().join("outside.txt");
    std::fs::write(&outside, b"outside secret").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, ws.join("escape-link.txt")).unwrap();
        std::fs::create_dir_all(ws.join("link_dir")).unwrap();
        std::os::unix::fs::symlink(&outside, ws.join("link_dir/inside-link.txt")).unwrap();
        std::fs::hard_link(&outside, ws.join("hardlink.txt")).unwrap();
    }

    let mut blocked_paths: Vec<&str> = internal_paths.to_vec();
    blocked_paths.extend([
        "../outside.txt",
        "/etc/passwd",
        "mounts/assets/a.txt",
        "mounts",
    ]);
    #[cfg(unix)]
    blocked_paths.extend(["escape-link.txt", "link_dir", "hardlink.txt"]);

    for p in blocked_paths {
        let src = encode_source(json!({"kind": "workspace", "paths": [p]}));
        let dl = client
            .get(format!("{base}/api/share/download?source={src}&allow_key_files=1"))
            .send()
            .await
            .unwrap();
        assert_eq!(dl.status(), 400, "download should block {p}");

        let pv: Value = client
            .get(format!("{base}/api/share/preview?source={src}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(pv["blocked"].is_string(), "preview should report blocked for {p}: {pv}");
    }

    let auth_res = client
        .get(format!("{base}/api/share/targets"))
        .header("authorization", "Bearer any-token")
        .send()
        .await
        .unwrap();
    assert_eq!(auth_res.status(), 403);
}

#[tokio::test]
async fn key_like_files_need_confirmation_then_pass_through_exactly() {
    let (_dir, kernel, base) = boot_server().await;
    let ws = workspace_dir(&kernel);
    let client = reqwest::Client::new();
    let env_bytes = b"API_KEY=abc123\nPASSWORD=hunter2\n";
    std::fs::write(ws.join(".env"), env_bytes).unwrap();
    std::fs::create_dir_all(ws.join("dirty_dir")).unwrap();
    std::fs::write(ws.join("dirty_dir/ok.txt"), b"ok").unwrap();
    std::fs::write(ws.join("dirty_dir/.env"), b"SECRET=1").unwrap();
    std::fs::write(ws.join("server.key"), b"-----KEY-----").unwrap();
    std::fs::write(ws.join("adult-notes.txt"), b"18+ private notes the person chose").unwrap();

    let src = encode_source(json!({"kind": "workspace", "paths": [".env"]}));
    let pv: Value = client
        .get(format!("{base}/api/share/preview?source={src}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(pv["blocked"].is_null(), "preview should not block .env: {pv}");
    assert_eq!(pv["key_files"], json!([".env"]));
    assert!(pv["key_warning"].as_str().unwrap().contains(".env"));
    assert!(pv["key_warning"].as_str().unwrap().contains("passwords or keys"));

    let refused = client
        .get(format!("{base}/api/share/download?source={src}"))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 409);
    let refused_body: Value = refused.json().await.unwrap();
    assert_eq!(refused_body["needs_key_confirm"], true);

    let allowed = client
        .get(format!("{base}/api/share/download?source={src}&allow_key_files=1"))
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status(), 200);
    assert_eq!(allowed.bytes().await.unwrap().as_ref(), env_bytes);

    let save_refused = client
        .post(format!("{base}/api/share/save"))
        .json(&json!({"source": {"kind": "workspace", "paths": [".env"]}, "name": "copy.env"}))
        .send()
        .await
        .unwrap();
    assert_eq!(save_refused.status(), 409);
    let saved: Value = client
        .post(format!("{base}/api/share/save"))
        .json(&json!({"source": {"kind": "workspace", "paths": [".env"]}, "name": "copy.env", "allow_key_files": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved["saved_as"], "saved/copy.env");
    assert_eq!(std::fs::read(ws.join("saved/copy.env")).unwrap(), env_bytes);

    let folder = encode_source(json!({"kind": "workspace", "paths": ["dirty_dir"]}));
    let fp: Value = client
        .get(format!("{base}/api/share/preview?source={folder}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let listed = fp["key_files"].as_array().unwrap();
    assert!(listed.iter().any(|v| v.as_str() == Some("dirty_dir/.env")), "folder warning should list dirty_dir/.env: {fp}");
    let folder_refused = client
        .get(format!("{base}/api/share/download?source={folder}"))
        .send()
        .await
        .unwrap();
    assert_eq!(folder_refused.status(), 409);
    let zip_bytes = client
        .get(format!("{base}/api/share/download?source={folder}&allow_key_files=1"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
    let mut env_in_zip = Vec::new();
    archive.by_name("dirty_dir/.env").unwrap().read_to_end(&mut env_in_zip).unwrap();
    assert_eq!(env_in_zip, b"SECRET=1");

    let bulk = encode_source(json!({"kind": "workspace", "paths": [".env", "server.key", "adult-notes.txt"]}));
    let bp: Value = client
        .get(format!("{base}/api/share/preview?source={bulk}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bulk_listed: Vec<&str> = bp["key_files"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(bulk_listed.contains(&".env"));
    assert!(bulk_listed.contains(&"server.key"));
    assert!(!bulk_listed.contains(&"adult-notes.txt"));
    assert!(bp["key_warning"].as_str().unwrap().contains(".env"));
    assert!(bp["key_warning"].as_str().unwrap().contains("server.key"));

    let adult = encode_source(json!({"kind": "workspace", "paths": ["adult-notes.txt"]}));
    let adult_dl = client
        .get(format!("{base}/api/share/download?source={adult}"))
        .send()
        .await
        .unwrap();
    assert_eq!(adult_dl.status(), 200);
    assert_eq!(adult_dl.bytes().await.unwrap().as_ref(), b"18+ private notes the person chose");

    let targets: Value = client.get(format!("{base}/api/share/targets")).send().await.unwrap().json().await.unwrap();
    let agent_id = targets["agents"][0]["id"].as_str().unwrap().to_owned();
    for kind in ["team", "device"] {
        let review: Value = client
            .post(format!("{base}/api/share/send/preview"))
            .json(&json!({"source": {"kind": "workspace", "paths": [".env"]}, "target": {"kind": kind}}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(review["key_files"], json!([".env"]));
        let warnings = review["warnings"].as_array().unwrap();
        assert!(warnings.iter().any(|w| w.as_str().unwrap().contains("Everyone paired")));
        assert!(warnings.iter().all(|w| !w.as_str().unwrap().contains("ban your account")));
    }

    let local_review: Value = client
        .post(format!("{base}/api/share/send/preview"))
        .json(&json!({"source": {"kind": "workspace", "paths": ["adult-notes.txt"]}, "target": {"kind": "agent", "id": agent_id}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let send_refused = client
        .post(format!("{base}/api/share/send"))
        .json(&json!({
            "source": {"kind": "workspace", "paths": [".env"]},
            "target": {"kind": "agent", "id": agent_id},
            "request_id": "key-send-1",
            "confirm": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(send_refused.status(), 409);

    let sent: Value = client
        .post(format!("{base}/api/share/send"))
        .json(&json!({
            "source": {"kind": "workspace", "paths": [".env"]},
            "target": {"kind": "agent", "id": agent_id},
            "request_id": "key-send-1",
            "confirm": true,
            "allow_key_files": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sent["state"], "sent");
    let saved_as = sent["saved_as"].as_str().unwrap();
    assert_eq!(std::fs::read(ws.join(saved_as)).unwrap(), env_bytes);

    let unconfirmed = client
        .post(format!("{base}/api/share/send"))
        .json(&json!({
            "source": {"kind": "workspace", "paths": [".env"]},
            "target": {"kind": "agent", "id": agent_id},
            "request_id": "key-send-2",
            "confirm": false,
            "allow_key_files": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(unconfirmed.status(), 400);
    let _ = local_review;
}

#[tokio::test]
async fn send_requires_confirm_enforces_limits_and_deduplicates_retries() {
    let (_dir, kernel, base) = boot_server().await;
    let ws = workspace_dir(&kernel);
    std::fs::write(ws.join("report.txt"), b"Quarterly report").unwrap();
    let client = reqwest::Client::new();

    // Get default targets (includes seeded agents)
    let targets: Value = client
        .get(format!("{base}/api/share/targets"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let agent_id = targets["agents"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(targets["team"]["enabled"], true);

    // Confirm false must fail
    let unconfirmed = client
        .post(format!("{base}/api/share/send"))
        .json(&json!({
            "source": {"kind": "workspace", "paths": ["report.txt"]},
            "target": {"kind": "team"},
            "request_id": "req-no-confirm",
            "confirm": false
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(unconfirmed.status(), 400);

    // Send to Team with request_id, then retry with same request_id -> no duplicate post
    let req_team = "req-team-retry-1";
    let t1: Value = client
        .post(format!("{base}/api/share/send"))
        .json(&json!({
            "source": {"kind": "workspace", "paths": ["report.txt"]},
            "target": {"kind": "team"},
            "request_id": req_team,
            "confirm": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(t1["state"], "sent");
    assert_eq!(t1["duplicate"], false);

    let t2: Value = client
        .post(format!("{base}/api/share/send"))
        .json(&json!({
            "source": {"kind": "workspace", "paths": ["report.txt"]},
            "target": {"kind": "team"},
            "request_id": req_team,
            "confirm": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(t2["state"], "sent");
    assert_eq!(t2["duplicate"], true);
    assert_eq!(t1["message_id"], t2["message_id"]);

    let team_view: Value = client
        .get(format!("{base}/api/team"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(team_view["posts"].as_array().unwrap().len(), 1);
    let post_id = team_view["posts"][0]["id"].as_str().unwrap().to_owned();
    let file_id = team_view["posts"][0]["files"][0]["id"].as_str().unwrap().to_owned();

    // Verify we can download the Team post and Team file via /api/share/download
    let post_src = encode_source(json!({"kind": "team_post", "id": post_id}));
    let post_dl = client
        .get(format!("{base}/api/share/download?source={post_src}&format=txt"))
        .send()
        .await
        .unwrap();
    assert_eq!(post_dl.status(), 200);
    assert!(post_dl.text().await.unwrap().contains("Shared report.txt"));

    let file_src = encode_source(json!({"kind": "team_file", "id": file_id}));
    let file_dl = client
        .get(format!("{base}/api/share/download?source={file_src}"))
        .send()
        .await
        .unwrap();
    assert_eq!(file_dl.status(), 200);
    assert_eq!(file_dl.bytes().await.unwrap().as_ref(), b"Quarterly report");

    // Send to Agent with request_id, then retry with same request_id -> no duplicate file or message
    let req_agent = "req-agent-retry-1";
    let a1: Value = client
        .post(format!("{base}/api/share/send"))
        .json(&json!({
            "source": {"kind": "workspace", "paths": ["report.txt"]},
            "target": {"kind": "agent", "id": agent_id},
            "request_id": req_agent,
            "confirm": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(a1["state"], "sent");
    assert_eq!(a1["duplicate"], false);
    let saved_as = a1["saved_as"].as_str().unwrap().to_owned();
    assert!(saved_as.starts_with("received/"), "saved_as={saved_as}");
    assert_eq!(std::fs::read(ws.join(&saved_as)).unwrap(), b"Quarterly report");

    let a2: Value = client
        .post(format!("{base}/api/share/send"))
        .json(&json!({
            "source": {"kind": "workspace", "paths": ["report.txt"]},
            "target": {"kind": "agent", "id": agent_id},
            "request_id": req_agent,
            "confirm": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(a2["state"], "sent");
    assert_eq!(a2["duplicate"], true);
    assert_eq!(a2["saved_as"], saved_as);

    // Agent conversation should have exactly 1 note
    let msgs: Value = client
        .get(format!("{base}/api/agents/{agent_id}/messages"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(msgs.as_array().unwrap().len(), 1);
    assert!(msgs[0]["content"].as_str().unwrap().contains(&saved_as));

    // Team > 8 MiB file rejected with clear error naming 8 MiB
    std::fs::File::create(ws.join("over8m.bin"))
        .unwrap()
        .set_len(8 * 1024 * 1024 + 1)
        .unwrap();
    let over_team = client
        .post(format!("{base}/api/share/send"))
        .json(&json!({
            "source": {"kind": "workspace", "paths": ["over8m.bin"]},
            "target": {"kind": "team"},
            "request_id": "req-over-team",
            "confirm": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(over_team.status(), 400);
    let over_body: Value = over_team.json().await.unwrap();
    assert!(over_body["error"].as_str().unwrap().contains("8 MiB"), "{over_body}");

    // Agent > 64 MiB file rejected with clear error naming 64 MiB
    std::fs::File::create(ws.join("over64m.bin"))
        .unwrap()
        .set_len(64 * 1024 * 1024 + 1)
        .unwrap();
    let over_agent = client
        .post(format!("{base}/api/share/send"))
        .json(&json!({
            "source": {"kind": "workspace", "paths": ["over64m.bin"]},
            "target": {"kind": "agent", "id": agent_id},
            "request_id": "req-over-agent",
            "confirm": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(over_agent.status(), 400);
    let over_agent_body: Value = over_agent.json().await.unwrap();
    assert!(
        over_agent_body["error"].as_str().unwrap().contains("64 MiB"),
        "{over_agent_body}"
    );
}

#[tokio::test]
async fn dashboard_ui_embeds_share_actions_script() {
    let (_dir, _kernel, base) = boot_server().await;
    let html = reqwest::Client::new()
        .get(format!("{base}/ui"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!html.contains("/* share actions */"));
    assert!(html.contains("/api/share"));
    assert!(html.contains("Offered by your agents"));
    assert!(html.contains("Save / send chat"));
}
