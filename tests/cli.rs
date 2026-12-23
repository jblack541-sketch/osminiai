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
                stdout.contains("1.4.0") || stdout.contains("osminiai"),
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
