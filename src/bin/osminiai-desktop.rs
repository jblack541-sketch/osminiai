#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(all(target_os = "linux", feature = "desktop-gui"))]
#[path = "../desktop_linux.rs"]
mod linux_desktop;

fn main() {
    std::panic::set_hook(Box::new(|info| note(&format!("panic: {info}"))));
    if let Err(err) = run() {
        note(&format!("stopped: {err}"));
        eprintln!("osminiai-desktop: {err}");
        std::process::exit(1);
    }
}

fn note(line: &str) {
    use std::io::Write;
    if let Some(dir) = std::env::home_dir().map(|home| home.join(".osminiai")) {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("desktop-crash.log"));
        if let Ok(mut file) = file {
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |t| t.as_secs());
            let _ = writeln!(file, "{time} {line}");
        }
    }
}

fn run() -> osminiai::Result<()> {
    #[cfg(all(target_os = "linux", feature = "desktop-gui"))]
    {
        return linux_desktop::run(note);
    }
    #[cfg(not(all(target_os = "linux", feature = "desktop-gui")))]
    {
        Err(osminiai::OsMiniError::Other(
            "osminiai-desktop is the Linux desktop app. Build it with --features desktop-gui on Linux."
                .into(),
        ))
    }
}
