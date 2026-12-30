use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use tempfile::tempdir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_osminiai")
}

#[test]
fn help_and_version_exit_cleanly_without_starting_the_server() {
    for flag in ["--help", "-h", "--version", "-V"] {
        let output = Command::new(bin()).arg(flag).output().unwrap();
        assert!(
            output.status.success(),
            "{flag} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stdout.contains("OSminiAI dashboard:") && !stderr.contains("OSminiAI dashboard:"),
            "{flag} started the dashboard"
        );
        if flag.contains('h') {
            assert!(
                stdout.contains("Usage:") || stdout.contains("osminiai"),
                "{stdout}"
            );
        } else {
            assert!(
                stdout.contains(env!("CARGO_PKG_VERSION")) || stdout.contains("osminiai"),
                "{stdout}"
            );
        }
    }
}

#[test]
fn vfs_write_from_file_and_stdin() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let src = dir.path().join("script.py");
    fs::write(&src, "print(\"hello from file\")\n").unwrap();

    let status = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "vfs",
            "write",
            "script.py",
            "--from-file",
            src.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(status.success());

    let output = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "vfs", "read", "script.py"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("hello from file"));

    let mut child = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "vfs",
            "write",
            "piped.html",
            "--stdin",
        ])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"<html><body>\"quoted\"</body></html>")
        .unwrap();
    assert!(child.wait().unwrap().success());
    let output = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "vfs",
            "read",
            "piped.html",
        ])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("\"quoted\""));

    let status = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "vfs",
            "write",
            "legacy.txt",
            "still works",
        ])
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn adapters_set_and_unset_write_home_config() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let blender = dir.path().join(if cfg!(windows) {
        "blender.exe"
    } else {
        "blender"
    });
    fs::write(&blender, b"stub").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&blender).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&blender, perms).unwrap();
    }

    let output = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "adapters",
            "set",
            "blender",
            blender.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cfg = fs::read_to_string(home.join("adapters.json")).unwrap();
    assert!(cfg.contains("blender"));

    let output = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "adapters",
            "unset",
            "blender",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
}

#[test]
fn exe_adjacent_adapters_json_is_used_when_home_missing() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let exe = std::path::PathBuf::from(bin());
    let beside = exe.parent().unwrap().join("adapters.json");
    let preexisting = beside.exists();
    if !preexisting {
        fs::write(
            &beside,
            br#"{"overrides":{"blender":"/portable/blender"},"extra_paths":[],"custom":[]}"#,
        )
        .unwrap();
    }
    let output = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "adapters", "list"])
        .output()
        .unwrap();
    if !preexisting {
        let _ = fs::remove_file(&beside);
    }
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    if !preexisting {
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            text.contains("/portable/blender") || text.contains("blender"),
            "{text}"
        );
    }
}

#[test]
fn mounts_cli_registers_read_only_folder() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let assets = dir.path().join("assets");
    fs::create_dir_all(&assets).unwrap();
    fs::write(assets.join("hero.txt"), b"hero").unwrap();

    let output = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "mounts",
            "add",
            assets.to_str().unwrap(),
            "assets",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let listed = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "mounts", "list"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&listed.stdout).contains("assets"));
    let read = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "vfs",
            "read",
            "mounts/assets/hero.txt",
        ])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&read.stdout), "hero");
}

#[test]
fn browser_daemon_auto_spawns_and_forwards_without_db_lock() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("daemon-home");

    // 1. Start daemon via CLI (must not hold redb lock while spawning serve).
    let start = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "browser", "daemon", "start"])
        .output()
        .unwrap();
    assert!(
        start.status.success(),
        "daemon start failed: stdout={} stderr={}",
        String::from_utf8_lossy(&start.stdout),
        String::from_utf8_lossy(&start.stderr)
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&start.stdout).expect("daemon start JSON");
    let pid = meta["pid"].as_u64().unwrap_or(0);
    assert!(pid > 0, "expected nonzero daemon pid: {meta}");

    // 2. Status while running must not fail with DB lock.
    let status = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "browser", "daemon", "status"])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "daemon status failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let status_json: serde_json::Value =
        serde_json::from_slice(&status.stdout).expect("daemon status JSON");
    assert_eq!(status_json["running"], serde_json::Value::Bool(true));

    // 3. Forwarding a browser adapter call with --daemon to the already-running daemon
    // must succeed without hitting 'Database already open. Cannot acquire lock.'
    let list_tabs = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "adapters",
            "run",
            "headless_browser_list_tabs",
            "--daemon",
        ])
        .output()
        .unwrap();
    assert!(
        list_tabs.status.success(),
        "--daemon forward failed: stdout={} stderr={}",
        String::from_utf8_lossy(&list_tabs.stdout),
        String::from_utf8_lossy(&list_tabs.stderr)
    );
    let stderr = String::from_utf8_lossy(&list_tabs.stderr);
    assert!(!stderr.contains("Database already open"), "{stderr}");

    // 4. Stop daemon cleanly.
    let stop = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "browser", "daemon", "stop"])
        .output()
        .unwrap();
    assert!(
        stop.status.success(),
        "daemon stop failed: {}",
        String::from_utf8_lossy(&stop.stderr)
    );
}

#[test]
fn watch_preserves_both_streams_and_exit_code_without_mini() {
    #[cfg(unix)]
    let output = Command::new(bin())
        .args(["companion", "watch", "--url", "http://127.0.0.1:0", "--", "sh", "-c"])
        .arg(r#"test "$OSMINIAI_AGENT_COMMAND" = 1 || exit 42; printf '%s\n' '{"type":"item.completed","item":{"type":"reasoning","text":"Testing"}}' 'plain text'; printf 'partial\377' >&2; exit 23"#)
        .output()
        .unwrap();
    #[cfg(windows)]
    let output = Command::new(bin())
        .args(["companion", "watch", "--url", "http://127.0.0.1:0", "--", "python", "-c"])
        .arg(r#"import os, sys; sys.exit(42) if os.environ.get('OSMINIAI_AGENT_COMMAND') != '1' else None; sys.stdout.buffer.write(b'{"type":"item.completed","item":{"type":"reasoning","text":"Testing"}}\nplain text\n'); sys.stdout.buffer.flush(); sys.stderr.buffer.write(b'partial\xff'); sys.stderr.buffer.flush(); sys.exit(23)"#)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(23), "{output:?}");
    assert_eq!(output.stdout, b"{\"type\":\"item.completed\",\"item\":{\"type\":\"reasoning\",\"text\":\"Testing\"}}\nplain text\n");
    assert_eq!(output.stderr, b"partial\xff");
}

#[test]
fn watch_preserves_stdin_bytes() {
    use std::io::Write;
    use std::process::Stdio;

    let input = b"{\"type\":\"item.completed\",\"item\":{\"type\":\"reasoning\",\"text\":\"Testing\"}}\nplain text\npartial\xff";
    for source in [&[][..], &["-"], &["--file", "-"]] {
        let mut child = Command::new(bin())
            .args(["companion", "watch", "--url", "http://127.0.0.1:0"])
            .args(source)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{source:?}: {output:?}");
        assert_eq!(output.stdout, input, "{source:?}");
    }
}

#[test]
fn agent_marker_blocks_host_before_mutation() {
    let home = tempdir().unwrap();
    let output = Command::new(bin())
        .env(osminiai::native::AGENT_MARKER, "")
        .arg("--home").arg(home.path())
        .args(["host", "desktop", "off"])
        .output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unavailable to agent commands"));
    assert!(!home.path().join("desktop.json").exists());
}
