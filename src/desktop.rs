use std::path::{Path, PathBuf};

pub const DESKTOP_EXE_NAME: &str = "OSminiAI-Desktop.exe";
pub const DESKTOP_WINDOW_TITLE: &str = "OSminiAI";
pub const DESKTOP_WINDOW_WIDTH: f64 = 1180.0;
pub const DESKTOP_WINDOW_HEIGHT: f64 = 780.0;

pub fn desktop_exe_beside(cli_exe: &Path) -> Option<PathBuf> {
    let dir = cli_exe.parent()?;
    let candidate = dir.join(DESKTOP_EXE_NAME);
    candidate.is_file().then_some(candidate)
}

pub fn should_handoff_to_desktop(args_len: usize, desktop_exe: Option<&Path>) -> bool {
    cfg!(windows) && args_len <= 1 && desktop_exe.is_some()
}

pub fn launch_desktop_detached(desktop_exe: &Path) -> std::io::Result<()> {
    let mut cmd = std::process::Command::new(dunce::simplified(desktop_exe));
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    cmd.spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn finds_desktop_exe_beside_cli_binary() {
        let dir = tempdir().unwrap();
        let cli = dir.path().join(if cfg!(windows) {
            "osminiai.exe"
        } else {
            "osminiai"
        });
        fs::write(&cli, b"cli").unwrap();
        assert!(desktop_exe_beside(&cli).is_none());
        let desktop = dir.path().join(DESKTOP_EXE_NAME);
        fs::write(&desktop, b"gui").unwrap();
        assert_eq!(desktop_exe_beside(&cli).as_deref(), Some(desktop.as_path()));
        assert!(!should_handoff_to_desktop(2, Some(desktop.as_path())));
        if cfg!(windows) {
            assert!(should_handoff_to_desktop(1, Some(desktop.as_path())));
        } else {
            assert!(!should_handoff_to_desktop(1, Some(desktop.as_path())));
        }
        assert_eq!(DESKTOP_WINDOW_TITLE, "OSminiAI");
        assert_eq!(DESKTOP_WINDOW_WIDTH, 1180.0);
        assert_eq!(DESKTOP_WINDOW_HEIGHT, 780.0);
    }
}
