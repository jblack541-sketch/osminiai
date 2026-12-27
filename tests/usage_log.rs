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
