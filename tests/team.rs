use std::process::Command;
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
