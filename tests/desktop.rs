use std::process::Command;

#[test]
fn desktop_binary_stays_windows_only_on_linux() {
    if cfg!(windows) {
        return;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_OSminiAI-Desktop"))
        .env("OSMINIAI_TTS", "off")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Windows desktop app"),
        "unexpected desktop stub output: {stderr}"
    );
}

#[test]
fn desktop_handoff_helpers_keep_cli_binary_name() {
    assert_eq!(osminiai::desktop::DESKTOP_EXE_NAME, "OSminiAI-Desktop.exe");
    assert_eq!(osminiai::desktop::DESKTOP_WINDOW_TITLE, "OSminiAI");
}
