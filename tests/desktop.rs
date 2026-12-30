#[cfg(not(feature = "desktop-gui"))]
#[test]
fn desktop_binary_stub_explains_desktop_gui_feature_without_feature() {
    use std::process::Command;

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
        stderr.contains("--features desktop-gui"),
        "unexpected desktop stub output: {stderr}"
    );
}

#[test]
fn desktop_handoff_helpers_keep_platform_binary_name() {
    if cfg!(windows) {
        assert_eq!(osminiai::desktop::DESKTOP_EXE_NAME, "OSminiAI-Desktop.exe");
    } else {
        assert_eq!(osminiai::desktop::DESKTOP_EXE_NAME, "osminiai-desktop");
    }
    assert_eq!(osminiai::desktop::DESKTOP_WINDOW_TITLE, "OSminiAI");
    assert_eq!(osminiai::desktop::DESKTOP_MINI_TITLE, "OSminiAI Mini");
}
