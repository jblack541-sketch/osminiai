use crate::adapters::vrooom::{
    resolve_cpu_renderer_choice, CpuRendererChoice, ResolvedCpuRenderer,
    CPU_RENDERER_ENV,
};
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

#[derive(Debug, Clone, Copy, PartialEq)]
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

pub const DEFAULT_WAIT_STABLE_TIMEOUT_MS: u64 = 15_000;
pub const WAIT_STABLE_POLL_MS: u64 = 50;
pub const WAIT_STABLE_INTERVAL_MS: u64 = 120;
pub const WAIT_STABLE_MATCH_PERCENT: f64 = 0.15;
pub const WAIT_STABLE_MEAN_DELTA: f64 = 1.5;

pub const AI_FAST_BLOCKED_URLS: &[&str] = &[
    "*://*.google-analytics.com/*",
    "*://*.googletagmanager.com/*",
    "*://*.googleadservices.com/*",
    "*://*.googlesyndication.com/*",
    "*://*.doubleclick.net/*",
    "*://*.facebook.net/*",
    "*://*.facebook.com/tr*",
    "*://*.hotjar.com/*",
    "*://*.scorecardresearch.com/*",
    "*://*.adnxs.com/*",
    "*://*.adsrvr.org/*",
    "*://*.ads-twitter.com/*",
    "*://*.analytics.yahoo.com/*",
    "*://*.segment.io/*",
    "*://*.segment.com/*",
    "*://*.mixpanel.com/*",
    "*://*.amplitude.com/*",
    "*://*.newrelic.com/*",
    "*://*.nr-data.net/*",
    "*://*.sentry.io/*",
    "*://*.clarity.ms/*",
    "*://*.optimizely.com/*",
    "*://*.crazyegg.com/*",
    "*://*.mouseflow.com/*",
    "*://*.quantserve.com/*",
    "*://*.chartbeat.com/*",
    "*://*.parsely.com/*",
    "*://*.taboola.com/*",
    "*://*.outbrain.com/*",
    "*://*.criteo.com/*",
    "*://*.amazon-adsystem.com/*",
    "*://*.adservice.google.com/*",
];

pub const BLOCK_MEDIA_URLS: &[&str] = &[
    "*.mp3", "*.wav", "*.ogg", "*.mp4", "*.m4a", "*.aac", "*.flac", "*.webm", "*.woff", "*.woff2",
    "*.ttf", "*.otf", "*.eot",
];

pub const REDUCED_MOTION_CSS: &str = "* { animation-duration: 0.001ms !important; transition-duration: 0.001ms !important; scroll-behavior: auto !important; }";

pub const REDUCED_MOTION_SCRIPT: &str = r#"(() => {
  const css = '* { animation-duration: 0.001ms !important; transition-duration: 0.001ms !important; scroll-behavior: auto !important; }';
  const inject = () => {
    if (document.querySelector('style[data-osminiai-ai-fast]')) return;
    const style = document.createElement('style');
    style.setAttribute('data-osminiai-ai-fast', '1');
    style.textContent = css;
    (document.head || document.documentElement).appendChild(style);
  };
  if (document.documentElement) inject();
  else document.addEventListener('DOMContentLoaded', inject);
})()"#;

#[derive(Debug, Clone, PartialEq)]
pub struct BrowserLaunchOpts {
    pub gpu: bool,
    pub wait_ms: u64,
    pub ai_fast: bool,
    pub swiftshader: bool,
    /// Requested Linux CPU renderer: `--cpu-renderer` / `cpu_renderer` JSON
    /// arg / `OSMINIAI_CPU_RENDERER`. Defaults to silent auto selection.
    pub cpu_renderer: CpuRendererChoice,
    pub fresh_profile: bool,
    pub block_media: bool,
    pub chrome_args: Vec<String>,
    pub block_urls: Vec<String>,
    pub wait_stable: bool,
    pub wait_stable_timeout_ms: u64,
    pub timings: bool,
}

impl Default for BrowserLaunchOpts {
    fn default() -> Self {
        Self {
            gpu: false,
            wait_ms: DEFAULT_WAIT_MS,
            ai_fast: false,
            swiftshader: false,
            cpu_renderer: CpuRendererChoice::Default,
            fresh_profile: false,
            block_media: false,
            chrome_args: Vec::new(),
            block_urls: Vec::new(),
            wait_stable: false,
            wait_stable_timeout_ms: DEFAULT_WAIT_STABLE_TIMEOUT_MS,
            timings: false,
        }
    }
}

impl BrowserLaunchOpts {
    pub fn new(gpu: bool, wait_ms: Option<u64>) -> crate::error::Result<Self> {
        Ok(Self {
            gpu,
            wait_ms: clamp_wait_ms(wait_ms.unwrap_or(DEFAULT_WAIT_MS))?,
            ..Self::default()
        })
    }

    pub fn from_args(args: &serde_json::Value) -> crate::error::Result<Self> {
        let fast = args["preset"] == "fast-webgl";
        let gpu = fast || args.get("gpu").and_then(|v| v.as_bool()).unwrap_or(false);
        let wait_ms = args.get("wait_ms").and_then(|v| v.as_u64());
        let mut opts = Self::new(gpu, wait_ms)?;
        opts.ai_fast = bool_arg(args, "ai_fast");
        opts.swiftshader = bool_arg(args, "swiftshader");
        opts.cpu_renderer = cpu_renderer_from_args(args)?;
        opts.fresh_profile = bool_arg(args, "fresh_profile");
        opts.block_media = bool_arg(args, "block_media") || opts.ai_fast;
        opts.wait_stable = bool_arg(args, "wait_stable");
        opts.timings = bool_arg(args, "timings") || opts.ai_fast;
        if let Some(timeout) = args
            .get("wait_stable_timeout_ms")
            .or_else(|| args.get("timeout_ms"))
            .and_then(|v| v.as_u64())
        {
            opts.wait_stable_timeout_ms = timeout.max(1);
        }
        const FPS_FLAGS: [&str; 2] = ["--disable-gpu-vsync", "--disable-frame-rate-limit"];
        if let Some(raw) = args.get("chrome_args") {
            opts.chrome_args = if let Some(flag) = raw.as_str() {
                vec![flag.to_owned()]
            } else {
                serde_json::from_value(raw.clone()).map_err(|_| {
                    crate::error::OsMiniError::Invalid(
                        "chrome_args requires a string or array of strings".into(),
                    )
                })?
            };
            for flag in &opts.chrome_args {
                if FPS_FLAGS.contains(&flag.as_str()) {
                    continue;
                }
                let name = flag.split('=').next().unwrap_or_default();
                if flag.contains(['\r', '\n', '\0'])
                    || !matches!(
                        name,
                        "--autoplay-policy"
                            | "--mute-audio"
                            | "--lang"
                            | "--accept-lang"
                            | "--window-size"
                            | "--force-device-scale-factor"
                            | "--disable-features"
                            | "--enable-features"
                            | "--disable-background-timer-throttling"
                            | "--disable-renderer-backgrounding"
                            | "--disable-backgrounding-occluded-windows"
                            | "--use-fake-ui-for-media-stream"
                            | "--use-fake-device-for-media-stream"
                            | "--disable-notifications"
                            | "--hide-scrollbars"
                            | "--force-prefers-reduced-motion"
                    )
                {
                    return Err(crate::error::OsMiniError::Invalid(format!(
                        "disallowed chrome_args flag {flag:?}"
                    )));
                }
            }
        }
        // Expand before pooling so process keys and live-tab checks see the effective flags.
        if bool_arg(args, "uncapped_fps") {
            for flag in FPS_FLAGS {
                if !opts.chrome_args.iter().any(|arg| arg == flag) {
                    opts.chrome_args.push(flag.into());
                }
            }
        }
        if fast {
            // GPU mode already selects WebGL and the platform ANGLE backend.
            opts.chrome_args.push("--force-prefers-reduced-motion".into());
        }
        if bool_arg(args, "autoplay") {
            opts.chrome_args
                .push("--autoplay-policy=no-user-gesture-required".into());
        }
        opts.block_urls = blocked_urls_from_args(args, &opts);
        Ok(opts)
    }

    pub fn uses_swiftshader(&self) -> bool {
        uses_swiftshader(self.swiftshader, cfg!(windows), self.gpu)
    }

    pub fn reduced_motion(&self) -> bool {
        self.ai_fast
    }

    pub fn process_key(&self) -> (bool, bool, bool, &'static str, Vec<String>) {
        // ai_fast only toggles per-page CDP settings (URL blocking, reduced motion)
        // and binary selection (checked separately by BrowserPool), not Chrome flags.
        // The CPU renderer choice is part of the key so switching renderers
        // relaunches the warm browser.
        (
            self.gpu,
            self.swiftshader,
            self.fresh_profile,
            self.cpu_renderer.pool_key(),
            self.chrome_args.clone(),
        )
    }
}

/// Parses the requested CPU renderer from tool args. Precedence inside one
/// call: the `cpu_renderer` string arg (the CLI `--cpu-renderer` flag is
/// normalized into it before this runs) > the legacy `swiftshader: true`
/// boolean > the `OSMINIAI_CPU_RENDERER` env var > default.
fn cpu_renderer_from_args(
    args: &serde_json::Value,
) -> crate::error::Result<CpuRendererChoice> {
    let json = match args.get("cpu_renderer") {
        None => None,
        Some(serde_json::Value::String(raw)) => Some(raw.as_str()),
        Some(_) => {
            return Err(crate::error::OsMiniError::Invalid(
                "cpu_renderer must be a string: swiftshader, vrooom, or auto".into(),
            ))
        }
    };
    let env = std::env::var(CPU_RENDERER_ENV).ok();
    resolve_cpu_renderer_choice(None, json, bool_arg(args, "swiftshader"), env.as_deref())
}

fn bool_arg(args: &serde_json::Value, key: &str) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

pub fn uses_swiftshader(explicit: bool, windows: bool, gpu: bool) -> bool {
    if gpu {
        return false;
    }
    if explicit {
        return true;
    }
    // Windows software WebGL is faster on d3d11-warp-webgl with plain --disable-gpu.
    // Non-Windows still benefits from SwiftShader for WebGL pages.
    !windows
}

pub fn blocked_urls_from_args(args: &serde_json::Value, opts: &BrowserLaunchOpts) -> Vec<String> {
    let mut urls = Vec::new();
    if opts.ai_fast {
        urls.extend(AI_FAST_BLOCKED_URLS.iter().map(|s| (*s).to_string()));
    }
    if opts.block_media {
        urls.extend(block_media_patterns());
    }
    urls.extend(string_list_arg(args, "block_urls"));
    urls.sort();
    urls.dedup();
    urls
}

pub fn block_media_patterns() -> Vec<String> {
    let mut out = Vec::new();
    for ext in BLOCK_MEDIA_URLS {
        out.push((*ext).to_string());
        out.push(format!("*://*/*{ext}"));
        out.push(format!("*://*/*{ext}?*"));
    }
    out
}

pub fn default_ai_fast_blocked_urls() -> Vec<String> {
    AI_FAST_BLOCKED_URLS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn string_list_arg(args: &serde_json::Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(serde_json::Value::String(text)) => text
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect(),
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .filter(|s| !s.trim().is_empty())
            .collect(),
        _ => Vec::new(),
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
    if args["preset"] == "fast-webgl" && args.get("wait_until").is_none() {
        return Ok(WaitUntil::DomContentLoaded);
    }
    WaitUntil::parse(args.get("wait_until").and_then(|v| v.as_str()))
}

pub fn init_scripts_from_args(args: &serde_json::Value) -> crate::error::Result<Vec<String>> {
    let mut scripts = Vec::new();
    if let Some(events) = args.get("track_events") {
        let events: Vec<String> = serde_json::from_value(events.clone())?;
        scripts.push(format!(
            r#"(() => {{
                const counters = window.__osminiai_qa = Object.create(null);
                for (const event of new Set({})) {{
                    counters[event] = 0;
                    window.addEventListener(event, () => counters[event]++, true);
                }}
            }})()"#,
            serde_json::to_string(&events)?
        ));
    }
    if let Some(value) = args.get("init_script") {
        push_init_script(&mut scripts, value)?;
    }
    if let Some(value) = args.get("hook_js") {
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
    browser_base_args_for(user_data_dir, &opts, false)
}

pub fn browser_base_args_for(
    user_data_dir: &Path,
    opts: &BrowserLaunchOpts,
    headless_shell: bool,
) -> Vec<String> {
    let mut args = vec![
        headless_flag(headless_shell).into(),
        "--disable-dev-shm-usage".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--allow-file-access-from-files".into(),
        format!("--user-data-dir={}", dunce::simplified(user_data_dir).display()),
    ];
    push_clean_headless_args(&mut args);
    if opts.wait_ms > 0 {
        args.push(format!("--virtual-time-budget={}", opts.wait_ms));
    }
    push_gpu_args(&mut args, opts);
    args.extend_from_slice(&opts.chrome_args);
    if cfg!(unix) {
        args.push("--no-sandbox".into());
    }
    args
}

fn headless_flag(headless_shell: bool) -> &'static str {
    if headless_shell {
        "--headless"
    } else {
        "--headless=new"
    }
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

pub fn dump_dom_args_for(
    user_data_dir: &Path,
    target: &str,
    opts: &BrowserLaunchOpts,
    headless_shell: bool,
) -> Vec<String> {
    let mut args = browser_base_args_for(user_data_dir, opts, headless_shell);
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
    args.push(format!("--screenshot={}", dunce::simplified(output).display()));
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
    args.push(format!("--print-to-pdf={}", dunce::simplified(output).display()));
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
    interactive_args_for(user_data_dir, &opts, viewport, false)
}

pub fn interactive_args_for(
    user_data_dir: &Path,
    opts: &BrowserLaunchOpts,
    viewport: Viewport,
    headless_shell: bool,
) -> Vec<String> {
    let mut args = vec![
        headless_flag(headless_shell).into(),
        "--disable-dev-shm-usage".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--allow-file-access-from-files".into(),
        format!("--user-data-dir={}", dunce::simplified(user_data_dir).display()),
        "--remote-debugging-port=0".into(),
        "--remote-debugging-address=127.0.0.1".into(),
        "--remote-allow-origins=*".into(),
        format!("--window-size={},{}", viewport.width, viewport.height),
    ];
    push_clean_headless_args(&mut args);
    push_gpu_args(&mut args, opts);
    args.extend_from_slice(&opts.chrome_args);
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
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-field-trial-config",
    "--disable-hang-monitor",
    "--disable-ipc-flooding-protection",
    "--disable-back-forward-cache",
    "--disable-popup-blocking",
    "--disable-prompt-on-repost",
    "--force-color-profile=srgb",
    "--metrics-recording-only",
    "--password-store=basic",
    "--use-mock-keychain",
    "--no-service-autorun",
    "--disable-search-engine-choice-screen",
    "--noerrdialogs",
    "--disable-features=AvoidUnnecessaryBeforeUnloadCheckSync,DestroyProfileOnBrowserClose,HttpsUpgrades,HttpsFirstBalancedModeAutoEnable,LensOverlay,MediaRouter,PaintHolding,SuppressFullscreenFromUnfocusedView,OptimizationHints,NetworkTimeServiceQuerying,PreconnectToSearch",
    "--enable-features=CDPScreenshotNewSurface",
    "--hide-scrollbars",
    "--mute-audio",
];

fn push_clean_headless_args(args: &mut Vec<String>) {
    args.push("--user-agent=Mozilla/5.0 AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 OSminiAI-Agent".into());
    for flag in CLEAN_HEADLESS_FLAGS {
        args.push((*flag).to_string());
    }
}

pub fn gpu_launch_flags(opts: &BrowserLaunchOpts, windows: bool) -> Vec<String> {
    let hardware_gpu = if windows {
        true
    } else {
        crate::adapters::site_profiles::detect_hardware_gpu()
    };
    gpu_launch_flags_with_hw(opts, windows, hardware_gpu)
}

pub fn gpu_launch_flags_with_hw(
    opts: &BrowserLaunchOpts,
    windows: bool,
    hardware_gpu: bool,
) -> Vec<String> {
    let decision = crate::adapters::vrooom::resolve_cpu_renderer(
        opts.cpu_renderer,
        cfg!(target_os = "linux"),
        hardware_gpu,
        &crate::adapters::vrooom::vrooom_status(),
    );
    gpu_launch_flags_resolved(opts, windows, hardware_gpu, decision.renderer)
}

/// Pure flag builder: `resolved` decides between the SwiftShader and VROOOM
/// CPU backends on Linux. Windows and GPU-mode flags never change.
pub fn gpu_launch_flags_resolved(
    opts: &BrowserLaunchOpts,
    windows: bool,
    hardware_gpu: bool,
    resolved: ResolvedCpuRenderer,
) -> Vec<String> {
    let mut args = Vec::new();
    if opts.gpu {
        args.push("--ignore-gpu-blocklist".into());
        args.push("--enable-webgl".into());
        if windows {
            args.push("--use-angle=d3d11".into());
        } else if !hardware_gpu {
            // Headless Linux without a hardware GPU (/dev/dri): use ANGLE Vulkan
            // SwiftShader with GPU compositing rather than falling back to slow
            // swiftshader-webgl software compositing.
            args.push("--use-gl=angle".into());
            args.push("--use-angle=swiftshader".into());
            args.push("--enable-unsafe-swiftshader".into());
        }
    } else if windows {
        if uses_swiftshader(opts.swiftshader, windows, opts.gpu) {
            push_swiftshader_flags(&mut args);
        } else {
            // Windows software fallback uses plain --disable-gpu (d3d11-warp-webgl).
            args.push("--disable-gpu".into());
        }
    } else if resolved == ResolvedCpuRenderer::Vrooom {
        // Verified VROOOM backend (ANGLE over the bundled Vulkan CPU ICD):
        // renderer "ANGLE (Google, Vulkan 1.4.369 (VROOOM ...), VROOOM)".
        args.push("--use-gl=angle".into());
        args.push("--use-angle=vulkan".into());
        args.push("--ignore-gpu-blocklist".into());
        args.push("--enable-features=Vulkan".into());
    } else {
        // Use ANGLE Vulkan SwiftShader without --disable-gpu: keeping the GPU
        // compositing pipeline avoids CPU readback stalls on WebGL/canvas pages.
        push_swiftshader_flags(&mut args);
    }
    args
}

fn push_swiftshader_flags(args: &mut Vec<String>) {
    args.push("--use-gl=angle".into());
    args.push("--use-angle=swiftshader".into());
    args.push("--enable-unsafe-swiftshader".into());
    args.push("--enable-webgl".into());
    args.push("--ignore-gpu-blocklist".into());
}

fn push_gpu_args(args: &mut Vec<String>, opts: &BrowserLaunchOpts) {
    args.extend(gpu_launch_flags(opts, cfg!(windows)));
}

pub fn file_url(path: &Path) -> String {
    let raw = dunce::simplified(path).display().to_string().replace('\\', "/");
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
        assert_software_default(&args);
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
        if cfg!(windows) || crate::adapters::site_profiles::detect_hardware_gpu() {
            assert!(!args.iter().any(|a| a == "--enable-unsafe-swiftshader"));
        }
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
        assert_software_default(&args);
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
    fn software_webgl_uses_auto_and_gpu_mode_uses_hardware_when_present() {
        let software = interactive_args(Path::new("/tmp/profile"), BrowserLaunchOpts::default());
        assert_software_default(&software);

        let gpu = interactive_args(
            Path::new("/tmp/profile"),
            BrowserLaunchOpts::new(true, None).unwrap(),
        );
        assert!(!gpu.iter().any(|a| a == "--disable-gpu"));
        assert!(gpu.iter().any(|a| a == "--enable-webgl"));
        assert!(gpu.iter().any(|a| a == "--ignore-gpu-blocklist"));
        if cfg!(windows) {
            assert!(!gpu.iter().any(|a| a == "--enable-unsafe-swiftshader"));
            assert!(gpu.iter().any(|a| a == "--use-angle=d3d11"));
        }

        let linux_hw_gpu =
            gpu_launch_flags_with_hw(&BrowserLaunchOpts::new(true, None).unwrap(), false, true);
        assert!(!linux_hw_gpu.iter().any(|a| a == "--enable-unsafe-swiftshader"));
        assert!(linux_hw_gpu.iter().any(|a| a == "--enable-webgl"));

        let linux_no_gpu =
            gpu_launch_flags_with_hw(&BrowserLaunchOpts::new(true, None).unwrap(), false, false);
        assert!(linux_no_gpu.iter().any(|a| a == "--use-angle=swiftshader"));
        assert!(linux_no_gpu.iter().any(|a| a == "--enable-unsafe-swiftshader"));
    }

    fn assert_software_default(args: &[String]) {
        if cfg!(windows) {
            assert!(
                args.iter().any(|a| a == "--disable-gpu"),
                "Windows software mode must use plain --disable-gpu"
            );
            assert!(
                !args.iter().any(|a| a == "--enable-unsafe-swiftshader"),
                "Windows software mode must use plain --disable-gpu"
            );
        } else {
            assert!(!args.iter().any(|a| a == "--disable-gpu"));
            assert!(args.iter().any(|a| a == "--use-gl=angle"));
            let vrooom = cfg!(target_os = "linux")
                && !crate::adapters::site_profiles::detect_hardware_gpu()
                && crate::adapters::vrooom::vrooom_status().usable;
            assert_eq!(args.iter().any(|a| a == "--use-angle=vulkan"), vrooom);
            assert_eq!(args.iter().any(|a| a == "--enable-features=Vulkan"), vrooom);
            assert_eq!(args.iter().any(|a| a == "--use-angle=swiftshader"), !vrooom);
            assert_eq!(args.iter().any(|a| a == "--enable-unsafe-swiftshader"), !vrooom);
        }
    }

    #[test]
    fn windows_default_software_flags_omit_swiftshader_and_keep_timer_flags() {
        let windows_software = gpu_launch_flags(&BrowserLaunchOpts::default(), true);
        assert!(windows_software.iter().any(|a| a == "--disable-gpu"));
        assert!(!windows_software
            .iter()
            .any(|a| a == "--enable-unsafe-swiftshader"));

        let linux_software = gpu_launch_flags_with_hw(&BrowserLaunchOpts::default(), false, true);
        assert!(!linux_software.iter().any(|a| a == "--disable-gpu"));
        assert!(linux_software.iter().any(|a| a == "--use-gl=angle"));
        assert!(linux_software
            .iter()
            .any(|a| a == "--use-angle=swiftshader"));
        assert!(linux_software
            .iter()
            .any(|a| a == "--enable-unsafe-swiftshader"));

        let forced = BrowserLaunchOpts {
            swiftshader: true,
            ..BrowserLaunchOpts::default()
        };
        let windows_forced = gpu_launch_flags(&forced, true);
        assert!(windows_forced
            .iter()
            .any(|a| a == "--use-angle=swiftshader"));
        assert!(windows_forced
            .iter()
            .any(|a| a == "--enable-unsafe-swiftshader"));

        let args = interactive_args(Path::new("/tmp/profile"), BrowserLaunchOpts::default());
        assert!(args
            .iter()
            .any(|a| a == "--disable-background-timer-throttling"));
        assert!(args
            .iter()
            .any(|a| a == "--disable-backgrounding-occluded-windows"));
        assert!(args.iter().any(|a| a == "--disable-renderer-backgrounding"));
        if cfg!(windows) {
            assert!(!args.iter().any(|a| a == "--enable-unsafe-swiftshader"));
        }
    }

    #[test]
    fn ai_fast_blocked_urls_and_block_media_patterns() {
        let opts = BrowserLaunchOpts::from_args(&serde_json::json!({
            "ai_fast": true,
            "block_urls": ["*://example.com/editor.js"]
        }))
        .unwrap();
        assert!(opts.ai_fast);
        assert!(opts.block_media);
        assert!(opts
            .block_urls
            .iter()
            .any(|u| u.contains("google-analytics.com")));
        assert!(opts
            .block_urls
            .iter()
            .any(|u| u.contains("googletagmanager")));
        assert!(opts.block_urls.iter().any(|u| u.contains(".mp3")));
        assert!(opts.block_urls.iter().any(|u| u.contains(".woff2")));
        assert!(opts
            .block_urls
            .iter()
            .any(|u| u == "*://example.com/editor.js"));
        assert!(REDUCED_MOTION_CSS.contains("animation-duration: 0.001ms"));
        assert!(REDUCED_MOTION_CSS.contains("transition-duration: 0.001ms"));
        assert!(REDUCED_MOTION_CSS.contains("scroll-behavior: auto"));
        assert!(REDUCED_MOTION_SCRIPT.contains("animation-duration: 0.001ms"));
        assert!(REDUCED_MOTION_SCRIPT.contains("data-osminiai-ai-fast"));

        let media_only = BrowserLaunchOpts::from_args(&serde_json::json!({
            "block_media": true
        }))
        .unwrap();
        assert!(!media_only.ai_fast);
        assert!(media_only.block_urls.iter().any(|u| u.contains(".ttf")));
        assert!(!media_only
            .block_urls
            .iter()
            .any(|u| u.contains("google-analytics.com")));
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

    #[test]
    fn cpu_renderer_parses_from_args_with_precedence_and_validation() {
        // Default when nothing is set.
        assert_eq!(
            BrowserLaunchOpts::from_args(&serde_json::json!({})).unwrap().cpu_renderer,
            CpuRendererChoice::Default
        );
        // Legacy swiftshader boolean keeps meaning SwiftShader.
        assert_eq!(
            BrowserLaunchOpts::from_args(&serde_json::json!({"swiftshader": true}))
                .unwrap()
                .cpu_renderer,
            CpuRendererChoice::SwiftShader
        );
        // Explicit cpu_renderer string wins over the boolean.
        assert_eq!(
            BrowserLaunchOpts::from_args(&serde_json::json!({
                "swiftshader": true, "cpu_renderer": "vrooom"
            }))
            .unwrap()
            .cpu_renderer,
            CpuRendererChoice::Vrooom
        );
        // Case-insensitive and trimmed.
        assert_eq!(
            BrowserLaunchOpts::from_args(&serde_json::json!({"cpu_renderer": " Auto "}))
                .unwrap()
                .cpu_renderer,
            CpuRendererChoice::Auto
        );
        // Invalid values fail with the valid values listed.
        let err = BrowserLaunchOpts::from_args(&serde_json::json!({"cpu_renderer": "metal"}))
            .unwrap_err();
        assert!(err.to_string().contains("swiftshader, vrooom, auto"), "{err}");
        // Non-string values are rejected.
        let err = BrowserLaunchOpts::from_args(&serde_json::json!({"cpu_renderer": 3}))
            .unwrap_err();
        assert!(err.to_string().contains("cpu_renderer must be a string"), "{err}");
    }

    #[test]
    fn linux_vrooom_flags_replace_swiftshader_flags() {
        let opts = BrowserLaunchOpts::default();
        let flags = gpu_launch_flags_resolved(&opts, false, false, ResolvedCpuRenderer::Vrooom);
        assert_eq!(
            flags,
            vec![
                "--use-gl=angle",
                "--use-angle=vulkan",
                "--ignore-gpu-blocklist",
                "--enable-features=Vulkan",
            ]
        );
        assert!(!flags.iter().any(|a| a == "--use-angle=swiftshader"));
        assert!(!flags.iter().any(|a| a == "--enable-unsafe-swiftshader"));
        assert!(!flags.iter().any(|a| a == "--disable-gpu"));
    }

    #[test]
    fn linux_swiftshader_flags_stay_unchanged_when_resolved_swiftshader() {
        let opts = BrowserLaunchOpts::default();
        let flags =
            gpu_launch_flags_resolved(&opts, false, false, ResolvedCpuRenderer::SwiftShader);
        assert_eq!(
            flags,
            vec![
                "--use-gl=angle",
                "--use-angle=swiftshader",
                "--enable-unsafe-swiftshader",
                "--enable-webgl",
                "--ignore-gpu-blocklist",
            ]
        );
        assert!(!flags.iter().any(|a| a.contains("vulkan")));
        assert!(!flags.iter().any(|a| a.contains("Vulkan")));
    }

    #[test]
    fn windows_flags_are_unchanged_even_with_a_vrooom_resolution() {
        // Windows software default stays plain --disable-gpu.
        let software = gpu_launch_flags_resolved(
            &BrowserLaunchOpts::default(),
            true,
            true,
            ResolvedCpuRenderer::Vrooom,
        );
        assert_eq!(software, vec!["--disable-gpu"]);
        // Windows explicit swiftshader keeps the SwiftShader flags.
        let forced = BrowserLaunchOpts {
            swiftshader: true,
            ..BrowserLaunchOpts::default()
        };
        let forced_flags =
            gpu_launch_flags_resolved(&forced, true, true, ResolvedCpuRenderer::Vrooom);
        assert!(forced_flags.iter().any(|a| a == "--use-angle=swiftshader"));
        assert!(forced_flags
            .iter()
            .any(|a| a == "--enable-unsafe-swiftshader"));
        assert!(!forced_flags.iter().any(|a| a.contains("vulkan")));
        // Windows GPU mode keeps d3d11.
        let gpu_flags = gpu_launch_flags_resolved(
            &BrowserLaunchOpts::new(true, None).unwrap(),
            true,
            true,
            ResolvedCpuRenderer::Vrooom,
        );
        assert!(gpu_flags.iter().any(|a| a == "--use-angle=d3d11"));
        assert!(!gpu_flags.iter().any(|a| a.contains("vulkan")));
    }

    #[test]
    fn gpu_mode_flags_ignore_the_resolved_cpu_renderer() {
        // Hardware path wins: no Vulkan flags even when VROOOM resolved.
        let opts = BrowserLaunchOpts::new(true, None).unwrap();
        let no_hw = gpu_launch_flags_resolved(&opts, false, false, ResolvedCpuRenderer::Vrooom);
        assert!(no_hw.iter().any(|a| a == "--ignore-gpu-blocklist"));
        assert!(no_hw.iter().any(|a| a == "--enable-webgl"));
        assert!(no_hw.iter().any(|a| a == "--use-angle=swiftshader"));
        assert!(!no_hw.iter().any(|a| a.contains("vulkan")));
        let with_hw =
            gpu_launch_flags_resolved(&opts, false, true, ResolvedCpuRenderer::Vrooom);
        assert!(with_hw.iter().any(|a| a == "--enable-webgl"));
        assert!(!with_hw.iter().any(|a| a.contains("vulkan")));
        assert!(!with_hw.iter().any(|a| a == "--enable-unsafe-swiftshader"));
    }

    #[test]
    fn process_key_includes_the_cpu_renderer_choice() {
        let default = BrowserLaunchOpts::default().process_key();
        let swiftshader = BrowserLaunchOpts {
            cpu_renderer: CpuRendererChoice::SwiftShader,
            ..BrowserLaunchOpts::default()
        }
        .process_key();
        assert_ne!(default.3, swiftshader.3);
        let vrooom = BrowserLaunchOpts {
            cpu_renderer: CpuRendererChoice::Vrooom,
            ..BrowserLaunchOpts::default()
        }
        .process_key();
        assert_ne!(default.3, vrooom.3);
        let auto = BrowserLaunchOpts {
            cpu_renderer: CpuRendererChoice::Auto,
            ..BrowserLaunchOpts::default()
        }
        .process_key();
        assert_ne!(vrooom.3, auto.3);
        assert_eq!(default, auto);
        assert_eq!(default.0, false);
        assert_eq!(default.1, false);
        assert_eq!(default.2, false);
    }
}

#[test]
fn qa_launch_flags() {
    use serde_json::json;
    let flag = "--autoplay-policy=no-user-gesture-required";
    let opts = BrowserLaunchOpts::from_args(&json!({"autoplay":true})).unwrap();
    assert_eq!(opts.chrome_args, [flag]);
    assert_eq!(
        opts,
        BrowserLaunchOpts::from_args(&json!({"chrome_args":flag})).unwrap()
    );
    for bad in [
        "--remote-debugging-port=1",
        "--remote-debugging-address=x",
        "--user-data-dir=x",
        "lang",
        "--lang=x\ny",
    ] {
        assert!(BrowserLaunchOpts::from_args(&json!({"chrome_args":[bad]})).is_err());
    }
}

#[test]
fn uncapped_fps_launch_and_pool_keys() {
    use serde_json::json;
    let parse = |args| BrowserLaunchOpts::from_args(&args).unwrap();
    let default = parse(json!({}));
    assert_eq!(default, parse(json!({"uncapped_fps": false})));
    let opts = parse(json!({"uncapped_fps": true}));
    let flags = ["--disable-gpu-vsync", "--disable-frame-rate-limit"];
    assert_eq!(opts.chrome_args, flags);
    assert_eq!(opts, parse(json!({"chrome_args": flags})));
    assert_eq!(opts, parse(json!({"uncapped_fps": true, "chrome_args": flags[0]})));
    assert_ne!(default.process_key(), opts.process_key());
    for flag in flags {
        assert!(!default.chrome_args.iter().any(|arg| arg == flag));
        for args in [
            browser_base_args_for(Path::new("."), &opts, true),
            interactive_args_for(Path::new("."), &opts, Viewport::default(), true),
        ] {
            assert_eq!(args.iter().filter(|arg| *arg == flag).count(), 1);
        }
        for suffix in ["=1", "-extra", "\n--no-sandbox"] {
            assert!(BrowserLaunchOpts::from_args(&json!({
                "uncapped_fps": true, "chrome_args": format!("{flag}{suffix}")
            })).is_err());
        }
    }
}
