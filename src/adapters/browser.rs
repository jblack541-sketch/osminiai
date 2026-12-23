use std::path::Path;

pub const DEFAULT_WAIT_MS: u64 = 0;
pub const MIN_WAIT_MS: u64 = 0;
pub const MAX_WAIT_MS: u64 = 120_000;
pub const DEFAULT_VIEWPORT_WIDTH: u32 = 1280;
pub const DEFAULT_VIEWPORT_HEIGHT: u32 = 720;
pub const DEFAULT_DEVICE_SCALE_FACTOR: f64 = 1.0;
pub const DEFAULT_BROWSER_IDLE_MS: u64 = 60_000;
pub const DEFAULT_NAV_TIMEOUT_MS: u64 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitUntil {
    DomContentLoaded,
    Load,
    NetworkIdle,
}

impl WaitUntil {
    pub fn parse(raw: Option<&str>) -> crate::error::Result<Self> {
        match raw.unwrap_or("load").trim().to_ascii_lowercase().as_str() {
            "" | "load" => Ok(Self::Load),
            "domcontentloaded" | "domcontentloadedevent" | "dcl" => Ok(Self::DomContentLoaded),
            "networkidle" | "networkidle0" | "networkidle2" => Ok(Self::NetworkIdle),
            other => Err(crate::error::OsMiniError::Invalid(format!(
                "wait_until must be domcontentloaded, load, or networkidle (got '{other}')"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DomContentLoaded => "domcontentloaded",
            Self::Load => "load",
            Self::NetworkIdle => "networkidle",
        }
    }
}

impl Default for WaitUntil {
    fn default() -> Self {
        Self::Load
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub device_scale_factor: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: DEFAULT_VIEWPORT_WIDTH,
            height: DEFAULT_VIEWPORT_HEIGHT,
            device_scale_factor: DEFAULT_DEVICE_SCALE_FACTOR,
        }
    }
}

impl Viewport {
    pub fn new(width: u32, height: u32, device_scale_factor: f64) -> crate::error::Result<Self> {
        if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
            return Err(crate::error::OsMiniError::Invalid(
                "viewport width and height must be between 1 and 16384".into(),
            ));
        }
        if !(device_scale_factor.is_finite()
            && device_scale_factor > 0.0
            && device_scale_factor <= 8.0)
        {
            return Err(crate::error::OsMiniError::Invalid(
                "device_scale_factor must be between 0 and 8".into(),
            ));
        }
        Ok(Self {
            width,
            height,
            device_scale_factor,
        })
    }

    pub fn from_args(args: &serde_json::Value) -> crate::error::Result<Self> {
        let width = args
            .get("width")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_VIEWPORT_WIDTH as u64) as u32;
        let height = args
            .get("height")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_VIEWPORT_HEIGHT as u64) as u32;
        let device_scale_factor = args
            .get("device_scale_factor")
            .and_then(|v| v.as_f64())
            .unwrap_or(DEFAULT_DEVICE_SCALE_FACTOR);
        Self::new(width, height, device_scale_factor)
    }
}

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

pub fn wait_until_from_args(args: &serde_json::Value) -> crate::error::Result<WaitUntil> {
    WaitUntil::parse(args.get("wait_until").and_then(|v| v.as_str()))
}

pub fn init_scripts_from_args(args: &serde_json::Value) -> crate::error::Result<Vec<String>> {
    let mut scripts = Vec::new();
    if let Some(value) = args.get("init_script") {
        push_init_script(&mut scripts, value)?;
    }
    if let Some(value) = args.get("evaluate_on_new_document") {
        push_init_script(&mut scripts, value)?;
    }
    Ok(scripts)
}

fn push_init_script(
    scripts: &mut Vec<String>,
    value: &serde_json::Value,
) -> crate::error::Result<()> {
    if let Some(text) = value.as_str() {
        if text.trim().is_empty() {
            return Err(crate::error::OsMiniError::Invalid(
                "init_script cannot be empty".into(),
            ));
        }
        scripts.push(text.to_string());
        return Ok(());
    }
    if let Some(items) = value.as_array() {
        for item in items {
            let text = item.as_str().ok_or_else(|| {
                crate::error::OsMiniError::Invalid("init_script entries must be strings".into())
            })?;
            if text.trim().is_empty() {
                return Err(crate::error::OsMiniError::Invalid(
                    "init_script cannot be empty".into(),
                ));
            }
            scripts.push(text.to_string());
        }
        return Ok(());
    }
    Err(crate::error::OsMiniError::Invalid(
        "init_script must be a string or array of strings".into(),
    ))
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
    ];
    push_clean_headless_args(&mut args);
    if opts.wait_ms > 0 {
        args.push(format!("--virtual-time-budget={}", opts.wait_ms));
    }
    push_gpu_args(&mut args, opts.gpu);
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
    pdf_args_with(user_data_dir, target, output, BrowserLaunchOpts::default())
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
    interactive_args_with_viewport(user_data_dir, opts, Viewport::default())
}

pub fn interactive_args_with_viewport(
    user_data_dir: &Path,
    opts: BrowserLaunchOpts,
    viewport: Viewport,
) -> Vec<String> {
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
        format!("--window-size={},{}", viewport.width, viewport.height),
    ];
    push_clean_headless_args(&mut args);
    push_gpu_args(&mut args, opts.gpu);
    if cfg!(unix) {
        args.push("--no-sandbox".into());
    }
    args.push("about:blank".into());
    args
}

pub const CLEAN_HEADLESS_FLAGS: &[&str] = &[
    "--disable-extensions",
    "--disable-component-extensions-with-background-pages",
    "--disable-component-update",
    "--disable-background-networking",
    "--disable-sync",
    "--disable-default-apps",
    "--disable-breakpad",
    "--hide-scrollbars",
    "--mute-audio",
];

fn push_clean_headless_args(args: &mut Vec<String>) {
    for flag in CLEAN_HEADLESS_FLAGS {
        args.push((*flag).to_string());
    }
}

fn push_gpu_args(args: &mut Vec<String>, gpu: bool) {
    if gpu {
        args.push("--ignore-gpu-blocklist".into());
        args.push("--enable-webgl".into());
        #[cfg(windows)]
        {
            args.push("--use-angle=d3d11".into());
        }
    } else {
        args.push("--disable-gpu".into());
        // Match Playwright headless Chrome so WebGL can use SwiftShader
        // instead of stalling on a slower fallback path.
        args.push("--enable-unsafe-swiftshader".into());
    }
}

pub fn file_url(path: &Path) -> String {
    let raw = path.display().to_string().replace('\\', "/");
    if raw.starts_with('/') {
        format!("file://{raw}")
    } else {
        format!("file:///{raw}")
    }
}

pub fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 {
        return None;
    }
    if &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((width, height))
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
        assert!(args.iter().any(|a| a == "--enable-unsafe-swiftshader"));
        assert_clean_headless_flags(&args);
        assert!(!args.iter().any(|a| a.starts_with("--virtual-time-budget=")));
        assert!(args.iter().any(|a| a == "--dump-dom"));
        assert_eq!(args.last().unwrap(), "https://example.com");
        if cfg!(unix) {
            assert!(args.iter().any(|a| a == "--no-sandbox"));
        }
    }

    #[test]
    fn default_wait_ms_is_zero() {
        assert_eq!(DEFAULT_WAIT_MS, 0);
        assert_eq!(BrowserLaunchOpts::default().wait_ms, 0);
        assert_eq!(BrowserLaunchOpts::new(false, None).unwrap().wait_ms, 0);
    }

    #[test]
    fn wait_until_defaults_to_load_and_parses_aliases() {
        assert_eq!(WaitUntil::parse(None).unwrap(), WaitUntil::Load);
        assert_eq!(WaitUntil::parse(Some("load")).unwrap(), WaitUntil::Load);
        assert_eq!(
            WaitUntil::parse(Some("domcontentloaded")).unwrap(),
            WaitUntil::DomContentLoaded
        );
        assert_eq!(
            WaitUntil::parse(Some("networkidle")).unwrap(),
            WaitUntil::NetworkIdle
        );
        assert!(WaitUntil::parse(Some("never")).is_err());
    }

    #[test]
    fn gpu_mode_omits_disable_gpu_and_wait_is_configurable() {
        let opts = BrowserLaunchOpts::new(true, Some(12_000)).unwrap();
        let args = dump_dom_args_with(Path::new("/tmp/profile"), "https://example.com", opts);
        assert!(!args.iter().any(|a| a == "--disable-gpu"));
        assert!(!args.iter().any(|a| a == "--enable-unsafe-swiftshader"));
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
        assert!(args.iter().any(|a| a == "--enable-unsafe-swiftshader"));
        assert!(args.iter().any(|a| a == "--window-size=1280,720"));
        assert_clean_headless_flags(&args);
        assert_eq!(args.last().unwrap(), "about:blank");
        let user_data = args
            .iter()
            .find(|a| a.starts_with("--user-data-dir="))
            .unwrap();
        assert_eq!(user_data, "--user-data-dir=/tmp/profile");
    }

    fn assert_clean_headless_flags(args: &[String]) {
        for flag in CLEAN_HEADLESS_FLAGS {
            assert!(
                args.iter().any(|a| a == flag),
                "missing Playwright-style headless flag {flag}"
            );
        }
    }

    #[test]
    fn clean_headless_flags_are_present_for_dump_and_interactive() {
        let dump = dump_dom_args(Path::new("/tmp/profile"), "https://example.com");
        let interactive = interactive_args(Path::new("/tmp/profile"), BrowserLaunchOpts::default());
        assert_clean_headless_flags(&dump);
        assert_clean_headless_flags(&interactive);
        assert!(dump.iter().any(|a| a == "--user-data-dir=/tmp/profile"));
        assert!(interactive
            .iter()
            .any(|a| a == "--user-data-dir=/tmp/profile"));
    }

    #[test]
    fn software_webgl_uses_swiftshader_and_gpu_mode_does_not() {
        let software = interactive_args(Path::new("/tmp/profile"), BrowserLaunchOpts::default());
        assert!(software.iter().any(|a| a == "--disable-gpu"));
        assert!(software.iter().any(|a| a == "--enable-unsafe-swiftshader"));
        assert!(!software.iter().any(|a| a == "--enable-webgl"));

        let gpu = interactive_args(
            Path::new("/tmp/profile"),
            BrowserLaunchOpts::new(true, None).unwrap(),
        );
        assert!(!gpu.iter().any(|a| a == "--disable-gpu"));
        assert!(!gpu.iter().any(|a| a == "--enable-unsafe-swiftshader"));
        assert!(gpu.iter().any(|a| a == "--enable-webgl"));
        assert!(gpu.iter().any(|a| a == "--ignore-gpu-blocklist"));
        if cfg!(windows) {
            assert!(gpu.iter().any(|a| a == "--use-angle=d3d11"));
        }
    }

    #[test]
    fn viewport_and_init_script_parse_from_args() {
        let viewport = Viewport::from_args(&serde_json::json!({
            "width": 800,
            "height": 600,
            "device_scale_factor": 2.0
        }))
        .unwrap();
        assert_eq!(viewport.width, 800);
        assert_eq!(viewport.height, 600);
        assert_eq!(viewport.device_scale_factor, 2.0);
        assert!(Viewport::new(0, 600, 1.0).is_err());
        let scripts = init_scripts_from_args(&serde_json::json!({
            "init_script": "localStorage.setItem('theme','dark')"
        }))
        .unwrap();
        assert_eq!(scripts.len(), 1);
        assert!(init_scripts_from_args(&serde_json::json!({"init_script": ""})).is_err());
    }
}
