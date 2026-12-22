use std::path::Path;

pub fn browser_base_args(user_data_dir: &Path) -> Vec<String> {
    let mut args = vec![
        "--headless=new".into(),
        "--disable-gpu".into(),
        "--disable-dev-shm-usage".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--allow-file-access-from-files".into(),
        format!("--user-data-dir={}", user_data_dir.display()),
        "--virtual-time-budget=3000".into(),
    ];
    if cfg!(unix) {
        args.push("--no-sandbox".into());
    }
    args
}

pub fn dump_dom_args(user_data_dir: &Path, target: &str) -> Vec<String> {
    let mut args = browser_base_args(user_data_dir);
    args.push("--dump-dom".into());
    args.push(target.to_string());
    args
}

pub fn screenshot_args(
    user_data_dir: &Path,
    target: &str,
    output: &Path,
    width: u32,
    height: u32,
) -> Vec<String> {
    let mut args = browser_base_args(user_data_dir);
    args.push(format!("--window-size={width},{height}"));
    args.push(format!("--screenshot={}", output.display()));
    args.push(target.to_string());
    args
}

pub fn pdf_args(user_data_dir: &Path, target: &str, output: &Path) -> Vec<String> {
    let mut args = browser_base_args(user_data_dir);
    args.push(format!("--print-to-pdf={}", output.display()));
    args.push("--no-pdf-header-footer".into());
    args.push(target.to_string());
    args
}

pub fn file_url(path: &Path) -> String {
    let raw = path.display().to_string().replace('\\', "/");
    if raw.starts_with('/') {
        format!("file://{raw}")
    } else {
        format!("file:///{raw}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn dump_dom_args_are_headless() {
        let args = dump_dom_args(Path::new("/tmp/profile"), "https://example.com");
        assert!(args.iter().any(|a| a == "--headless=new"));
        assert!(args.iter().any(|a| a == "--disable-gpu"));
        assert!(args.iter().any(|a| a == "--dump-dom"));
        assert_eq!(args.last().unwrap(), "https://example.com");
        if cfg!(unix) {
            assert!(args.iter().any(|a| a == "--no-sandbox"));
        }
    }

    #[test]
    fn screenshot_and_pdf_args_include_output() {
        let shot = screenshot_args(
            Path::new("/tmp/profile"),
            "file:///tmp/page.html",
            Path::new("/tmp/out.png"),
            800,
            600,
        );
        assert!(shot.iter().any(|a| a.contains("--screenshot=")));
        assert!(shot.iter().any(|a| a == "--window-size=800,600"));

        let pdf = pdf_args(
            Path::new("/tmp/profile"),
            "https://example.com",
            &PathBuf::from("/tmp/out.pdf"),
        );
        assert!(pdf.iter().any(|a| a.contains("--print-to-pdf=")));
    }
}
