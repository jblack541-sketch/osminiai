use std::process::Command;
#[tokio::test]
async fn team_storage_is_hidden_from_overlapping_mounts() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let mut cfg = osminiai::KernelConfig::new(home.clone());
    cfg.memory_only = true;
    let k = osminiai::Kernel::boot(cfg).await.unwrap();
    k.mount_add(dir.path().to_str().unwrap(), "parent", false)
        .unwrap();
    let path = "mounts/parent/home/team/history.json";
    std::fs::create_dir_all(home.join("team")).unwrap();
    std::fs::write(home.join("team/history.json"), "{}").unwrap();
    // No named secrets and remote MCP off: Team storage alone must hide the mount.
    assert!(!home.join("private-secrets").exists());
    assert!(k.vfs_read("default", path).is_err());
}
#[test]
fn offline_exit() {
    let dir = tempfile::tempdir().unwrap();
    let run = |strict: bool, connected: bool| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_osminiai"));
        c.env("OSMINIAI_HOME", dir.path())
            .env("OSMINIAI_USER_DIR", dir.path())
            .env_remove("OSMINIAI_TEAM_TOKEN")
            .env_remove("OSMINIAI_TEAM_URL")
            .env_remove("OSMINIAI_TEAM_PROXY")
            .args([
                "team",
                "post",
                "--bot",
                &uuid::Uuid::new_v4().to_string(),
                "--doing",
                "test",
            ]);
        if connected {
            c.env("OSMINIAI_TEAM_URL", "http://localhost:0")
                .env("OSMINIAI_TEAM_TOKEN", uuid::Uuid::new_v4().to_string());
        }
        if strict {
            c.arg("--strict");
        }
        c.output().unwrap()
    };
    for connected in [false, true] {
        let result = run(false, connected);
        assert!(result.status.success() && result.stdout.is_empty() && result.stderr.is_empty());
        assert!(!run(true, connected).status.success());
    }
}
