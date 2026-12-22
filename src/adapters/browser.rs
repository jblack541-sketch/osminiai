use std::path::Path;

pub const DEFAULT_WAIT_MS: u64 = 3000;
pub const MIN_WAIT_MS: u64 = 0;
pub const MAX_WAIT_MS: u64 = 120_000;

#[derive(Debug, Clone, Copy)]
pub struct BrowserLaunchOpts {
    pub gpu: bool,
    pub wait_ms: u64,
}

impl Default for BrowserLaunchOpts {
    fn default() -> Self {
        Self {
            gpu: false,
            wait_ms: DEFAULT_WAIT_MS,
        }
    }
}

impl BrowserLaunchOpts {
    pub fn new(gpu: bool, wait_ms: Option<u64>) -> crate::error::Result<Self> {
        Ok(Self {
            gpu,
            wait_ms: clamp_wait_ms(wait_ms.unwrap_or(DEFAULT_WAIT_MS))?,
        })
    }
}

pub fn clamp_wait_ms(wait_ms: u64) -> crate::error::Result<u64> {
    if wait_ms > MAX_WAIT_MS {
        return Err(crate::error::OsMiniError::Invalid(format!(
            "wait_ms must be between {MIN_WAIT_MS} and {MAX_WAIT_MS}"
        )));
    }
    Ok(wait_ms)
}

pub fn browser_base_args(user_data_dir: &Path) -> Vec<String> {
    browser_base_args_with(user_data_dir, BrowserLaunchOpts::default())
}

pub fn browser_base_args_with(user_data_dir: &Path, opts: BrowserLaunchOpts) -> Vec<String> {
    let mut args = vec![
        "--headless=new".into(),
        "--disable-dev-shm-usage".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--allow-file-access-from-files".into(),
        format!("--user-data-dir={}", user_data_dir.display()),
        format!("--virtual-time-budget={}", opts.wait_ms),
    ];
    if opts.gpu {
        args.push("--ignore-gpu-blocklist".into());
        args.push("--enable-webgl".into());
        #[cfg(windows)]
        {
            args.push("--use-angle=d3d11".into());
        }
    } else {
        args.push("--disable-gpu".into());
    }
    if cfg!(unix) {
        args.push("--no-sandbox".into());
    }
    args
}

pub fn dump_dom_args(user_data_dir: &Path, target: &str) -> Vec<String> {
    dump_dom_args_with(user_data_dir, target, BrowserLaunchOpts::default())
}

pub fn dump_dom_args_with(
    user_data_dir: &Path,
    target: &str,
    opts: BrowserLaunchOpts,
) -> Vec<String> {
    let mut args = browser_base_args_with(user_data_dir, opts);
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
    screenshot_args_with(
        user_data_dir,
        target,
        output,
        width,
        height,
        BrowserLaunchOpts::default(),
    )
}

pub fn screenshot_args_with(
    user_data_dir: &Path,
    target: &str,
    output: &Path,
    width: u32,
    height: u32,
    opts: BrowserLaunchOpts,
) -> Vec<String> {
    let mut args = browser_base_args_with(user_data_dir, opts);
    args.push(format!("--window-size={width},{height}"));
    args.push(format!("--screenshot={}", output.display()));
    args.push(target.to_string());
    args
}

pub fn pdf_args(user_data_dir: &Path, target: &str, output: &Path) -> Vec<String> {
    pdf_args_with(
        user_data_dir,
        target,
        output,
        BrowserLaunchOpts::default(),
    )
}

pub fn pdf_args_with(
    user_data_dir: &Path,
    target: &str,
    output: &Path,
    opts: BrowserLaunchOpts,
) -> Vec<String> {
    let mut args = browser_base_args_with(user_data_dir, opts);
    args.push(format!("--print-to-pdf={}", output.display()));
    args.push("--no-pdf-header-footer".into());
    args.push(target.to_string());
    args
}

pub fn interactive_args(user_data_dir: &Path, opts: BrowserLaunchOpts) -> Vec<String> {
    let mut args = vec![
        "--headless=new".into(),
        "--disable-dev-shm-usage".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--allow-file-access-from-files".into(),
        format!("--user-data-dir={}", user_data_dir.display()),
        "--remote-debugging-port=0".into(),
        "--remote-debugging-address=127.0.0.1".into(),
        "--remote-allow-origins=*".into(),
    ];
    if opts.gpu {
        args.push("--ignore-gpu-blocklist".into());
        args.push("--enable-webgl".into());
        #[cfg(windows)]
        {
            args.push("--use-angle=d3d11".into());
        }
    } else {
        args.push("--disable-gpu".into());
    }
    if cfg!(unix) {
        args.push("--no-sandbox".into());
    }
    args.push("about:blank".into());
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
        assert!(args.iter().any(|a| a == "--virtual-time-budget=3000"));
        assert!(args.iter().any(|a| a == "--dump-dom"));
        assert_eq!(args.last().unwrap(), "https://example.com");
        if cfg!(unix) {
            assert!(args.iter().any(|a| a == "--no-sandbox"));
        }
    }

    #[test]
    fn gpu_mode_omits_disable_gpu_and_wait_is_configurable() {
        let opts = BrowserLaunchOpts::new(true, Some(12_000)).unwrap();
        let args = dump_dom_args_with(Path::new("/tmp/profile"), "https://example.com", opts);
        assert!(!args.iter().any(|a| a == "--disable-gpu"));
        assert!(args.iter().any(|a| a == "--enable-webgl"));
        assert!(args.iter().any(|a| a == "--virtual-time-budget=12000"));
        if cfg!(windows) {
            assert!(args.iter().any(|a| a == "--use-angle=d3d11"));
        }
        assert!(BrowserLaunchOpts::new(false, Some(MAX_WAIT_MS + 1)).is_err());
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

    #[test]
    fn interactive_args_bind_local_debugging_port() {
        let args = interactive_args(Path::new("/tmp/profile"), BrowserLaunchOpts::default());
        assert!(args.iter().any(|a| a == "--remote-debugging-port=0"));
        assert!(args
            .iter()
            .any(|a| a == "--remote-debugging-address=127.0.0.1"));
        assert!(args.iter().any(|a| a == "--disable-gpu"));
        assert_eq!(args.last().unwrap(), "about:blank");
    }
}
