use serde_json::Value;
use std::{fs, io::Write, process::Command};

#[test]
fn local_usage_lifecycle() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let dir = tmp.path().join("logs");
    let cli = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_osminiai"));
        c.current_dir(tmp.path())
            .env("OSMINIAI_HOME", &home)
            .env("OSMINIAI_USAGE_DIR", &dir)
            .env_remove("OSMINIAI_BOT")
            .env_remove("OSMINIAI_USAGE_LOG");
        c
    };
    let usage = |args: &[&str]| {
        let o = cli().arg("usage").args(args).output().unwrap();
        assert!(o.status.success(), "{:?}", o);
        String::from_utf8(o.stdout).unwrap()
    };
    usage(&["log", "--task", "ignored"]);
    assert!(!dir.exists() && !home.exists());
    usage(&["on", "--bot", "../A B"]);
    let status: Value = serde_json::from_str(&usage(&["status", "--json"])).unwrap();
    assert_eq!(status["bot"], ".--a-b");
    usage(&[
        "log",
        "--task",
        "compile",
        "--status",
        "ok",
        "--duration-ms",
        "15",
        "--retries",
        "2",
        "--workaround",
        "cache",
        "--note",
        "TOKEN=hidden",
    ]);
    let file = std::path::Path::new(status["file"].as_str().unwrap());
    let data = fs::read_to_string(file).unwrap();
    let row: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(row["note"], "TOKEN=[REDACTED]");
    assert!(cli()
        .env("OSMINIAI_USAGE_LOG", "false")
        .args(["usage", "idea", "ignored"])
        .status()
        .unwrap()
        .success());
    assert_eq!(data, fs::read_to_string(file).unwrap());
    let failed = cli()
        .args(["--memory-only", "vfs", "read", "/private-path"])
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(1));
    let data = fs::read_to_string(file).unwrap();
    assert!(!data.contains("private-path"));
    let auto: Value = serde_json::from_str(data.lines().last().unwrap()).unwrap();
    assert_eq!(auto["task"], "vfs read");
    assert_eq!(auto["exit_code"], 1);
    usage(&["off"]);
    usage(&["idea", "ignored"]);
    assert_eq!(data, fs::read_to_string(file).unwrap());
    assert!(cli()
        .env("OSMINIAI_USAGE_LOG", "on")
        .args(["usage", "idea", "reuse"])
        .status()
        .unwrap()
        .success());
    writeln!(
        fs::OpenOptions::new().append(true).open(file).unwrap(),
        "\n \t\r\n\u{2003}\nbroken"
    )
    .unwrap();
    let summary: Value = serde_json::from_str(&usage(&["summary", "--json"])).unwrap();
    assert_eq!(summary["malformed"], 1);
    let r = &summary["overall"];
    assert_eq!(r["total"], 3);
    assert_eq!(r["retries"], 2);
    assert_eq!(r["ideas"][0]["idea"], "reuse");
    assert_eq!(r["commands"]["vfs read"]["failures"], 1);
    assert_eq!(&summary["bots"][".--a-b"], r);
    let text = usage(&["summary"]);
    assert!(text.contains("Total entries: 3") && text.contains("Failures: 1"));
}

#[test]
fn auto_success_and_unwritable_destination() {
    let tmp = tempfile::tempdir().unwrap();
    let logs = tmp.path().join("logs");
    let write = |dir: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_osminiai"))
            .current_dir(tmp.path())
            .env("OSMINIAI_HOME", tmp.path())
            .env("OSMINIAI_USAGE_DIR", dir)
            .env("OSMINIAI_USAGE_LOG", "1")
            .env("OSMINIAI_BOT", "test")
            .args([
                "--memory-only",
                "vfs",
                "write",
                "private.txt",
                "private-content",
            ])
            .output()
            .unwrap()
    };
    let success = write(&logs);
    assert!(success.status.success(), "{success:?}");
    let file = fs::read_dir(logs.join("test"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let data = fs::read_to_string(&file).unwrap();
    assert!(!data.contains("private"));
    let row: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(row["task"], "vfs write");
    assert_eq!(row["status"], "ok");
    assert!(write(&file).status.success());
    assert_eq!(data, fs::read_to_string(file).unwrap());
}

fn usage_cli(home: &std::path::Path, cwd: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_osminiai"));
    cmd.current_dir(cwd)
        .env("OSMINIAI_HOME", home)
        .env_remove("OSMINIAI_USAGE_DIR")
        .env_remove("OSMINIAI_USAGE_LOG")
        .env_remove("OSMINIAI_BOT")
        .arg("usage");
    cmd
}

fn usage_json(cmd: &mut Command) -> Value {
    let output = cmd.arg("--json").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn relative_usage_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let home = base.join("home");
    let logs = base.join("usage");
    let on = usage_cli(&home, &base)
        .args(["on", "--dir", "./usage", "--bot", "NUL.x."])
        .output()
        .unwrap();
    assert!(on.status.success(), "{on:?}");
    assert!(String::from_utf8(on.stdout)
        .unwrap()
        .contains(&logs.display().to_string()));
    let saved: Value =
        serde_json::from_slice(&fs::read(home.join("usage-log.json")).unwrap()).unwrap();
    assert_eq!(saved["dir"], serde_json::json!(logs));
    assert!(!logs.exists());

    let cli = || usage_cli(&home, &home);
    let status = usage_json(cli().arg("status"));
    assert_eq!(status["dir"], saved["dir"]);
    assert!(cli().args(["idea", "test"]).status().unwrap().success());
    assert!(logs.join("_nul.x-").is_dir());
    let summary = usage_json(cli().args(["summary", "--bot", "NUL.x."]));
    assert_eq!(summary["overall"]["total"], 1);

    let status = usage_json(cli().env("OSMINIAI_USAGE_DIR", "./override").arg("status"));
    assert_eq!(status["dir"], serde_json::json!(home.join("override")));
    assert!(!home.join("override").exists());
}

#[cfg(windows)]
#[test]
fn verbatim_home_uses_plain_local_usage_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let home = fs::canonicalize(tmp.path()).unwrap();
    let plain = dunce::simplified(&home);
    let cli = || usage_cli(&home, plain);
    let status = usage_json(cli().arg("status"));
    assert_eq!(status["dir"], serde_json::json!(plain.join("usage")));
    assert!(!plain.join("usage").exists());
    let on = cli().args(["on", "--dir"]).arg(&home).output().unwrap();
    assert!(on.status.success(), "{on:?}");
    assert!(!String::from_utf8(on.stdout).unwrap().contains(r"\\?\"));
    assert_eq!(
        usage_json(cli().arg("status"))["dir"],
        serde_json::json!(plain)
    );
}

#[test]
fn adapter_errors_survive_cli_processes() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    usage_json(usage_cli(home, home).args(["on", "--bot", "test"]));
    let status = usage_json(usage_cli(home, home).arg("status"));
    for _ in 0..6 {
        let out = Command::new(env!("CARGO_BIN_EXE_osminiai"))
            .current_dir(home)
            .env("OSMINIAI_HOME", home)
            .env_remove("OSMINIAI_USAGE_DIR")
            .env_remove("OSMINIAI_BOT")
            .env_remove("OSMINIAI_USAGE_LOG")
            .args(["--memory-only", "adapters", "run", "missing_adapter"])
            .output()
            .unwrap();
        assert!(!out.status.success());
    }
    let data = fs::read_to_string(status["file"].as_str().unwrap()).unwrap();
    let rows: Vec<Value> = data
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 6);
    for row in &rows {
        assert_eq!(row["status"], "fail");
        assert!(
            row["error"].as_str().unwrap().contains("missing_adapter"),
            "{row}"
        );
    }
    assert!(rows[5]["error"].as_str().unwrap().contains("cooldown"));
}
