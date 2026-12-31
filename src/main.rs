use osminiai::cli;

#[cfg(any(windows, test))]
fn desktop_launch(exe: &std::path::Path, argc: usize) -> bool {
    argc == 1
        && exe
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(std::ffi::OsStr::new("OSminiAI-Desktop.exe")))
}

#[test]
fn only_desktop_shortcuts_detach() {
    use std::path::Path;
    let desktop = Path::new("osminiai-DESKTOP.EXE");
    assert!(desktop_launch(desktop, 1));
    assert!(!desktop_launch(desktop, 2));
    assert!(!desktop_launch(Path::new("osminiai.exe"), 1));
}

fn main() {
    #[cfg(windows)]
    if std::env::current_exe().is_ok_and(|exe| desktop_launch(&exe, std::env::args_os().len())) {
        // Detach before even building the runtime. Never hide a shared terminal.
        unsafe {
            windows_sys::Win32::System::Console::FreeConsole();
        }
    }
    run();
}

#[tokio::main]
async fn run() {
    if let Err(err) = cli::run().await {
        if std::env::args_os().any(|s| s == "--json") {
            println!(
                "{}",
                serde_json::json!({"ok":false,"error":err.to_string()})
            )
        }
        eprintln!("osminiai: {err}");
        std::process::exit(1);
    }
}
