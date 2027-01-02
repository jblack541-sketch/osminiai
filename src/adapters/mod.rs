pub(crate) mod backoff;
pub mod blender;
pub mod browser;
pub mod cdp;
pub mod custom;
pub mod daemon;
pub mod discover;
pub mod host_output;
pub mod live_tabs;
pub mod page_map;
pub(crate) mod login;
pub mod pool;
pub mod profile;
pub(crate) mod qa;
pub mod site_profiles;
pub mod stage;
pub mod visual;
pub mod vrooom;

use crate::error::{OsMiniError, Result};
use crate::mounts::MountTable;
use crate::vfs::Vfs;
use discover::{
    blender_binary_names, blender_standard_locations, browser_binary_names,
    browser_standard_locations, find_binary, headless_shell_binary_names,
    headless_shell_standard_locations, load_adapter_config, AdapterFileConfig, AdapterPolicy,
    CustomAdapterConfig,
};
use parking_lot::Mutex;
use pool::BrowserPool;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use stage::StageDir;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::time::Instant;

pub use discover::{AdapterFileConfig as AdapterConfigFile, AdapterPolicy as HeadlessPolicy};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterInfo {
    pub id: String,
    pub name: String,
    pub available: bool,
    pub binary: Option<String>,
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterRunResult {
    pub adapter: String,
    pub tool: String,
    pub binary: String,
    pub args: Vec<String>,
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
    pub outputs: Vec<String>,
    /// Host filesystem paths written via `output_host` (outside the VFS view).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_outputs: Vec<String>,
    pub snapshot_id: Option<String>,
    pub duration_ms: u64,
}

pub trait HeadlessAdapter: Send + Sync {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn tools(&self) -> Vec<String>;
    fn discover(&self, cfg: &AdapterFileConfig) -> AdapterInfo;
}

pub struct BrowserAdapter;
pub struct BlenderAdapter;
pub struct CustomAdapter {
    pub cfg: CustomAdapterConfig,
}

impl HeadlessAdapter for BrowserAdapter {
    fn id(&self) -> &str {
        "browser"
    }
    fn name(&self) -> &str {
        "Headless Browser"
    }
    fn tools(&self) -> Vec<String> {
        vec![
            "headless_browser_dump_dom".into(),
            "headless_browser_screenshot".into(),
            "headless_browser_pdf".into(),
            "headless_browser_interact".into(),
            "headless_browser_page_map".into(),
            "headless_browser_observe".into(),
            "headless_browser_close".into(),
            "headless_browser_list_tabs".into(),
            "headless_browser_close_tab".into(),
        ]
    }
    fn discover(&self, cfg: &AdapterFileConfig) -> AdapterInfo {
        let binary = discover_browser(cfg);
        AdapterInfo {
            id: self.id().into(),
            name: self.name().into(),
            available: binary.is_some(),
            binary: binary.map(|p| p.display().to_string()),
            tools: self.tools(),
        }
    }
}

impl HeadlessAdapter for BlenderAdapter {
    fn id(&self) -> &str {
        "blender"
    }
    fn name(&self) -> &str {
        "Headless Blender"
    }
    fn tools(&self) -> Vec<String> {
        vec![
            "headless_blender_render".into(),
            "headless_blender_python".into(),
        ]
    }
    fn discover(&self, cfg: &AdapterFileConfig) -> AdapterInfo {
        let binary = discover_blender(cfg);
        AdapterInfo {
            id: self.id().into(),
            name: self.name().into(),
            available: binary.is_some(),
            binary: binary.map(|p| p.display().to_string()),
            tools: self.tools(),
        }
    }
}

impl HeadlessAdapter for CustomAdapter {
    fn id(&self) -> &str {
        &self.cfg.name
    }
    fn name(&self) -> &str {
        &self.cfg.name
    }
    fn tools(&self) -> Vec<String> {
        vec!["headless_custom_run".into()]
    }
    fn discover(&self, cfg: &AdapterFileConfig) -> AdapterInfo {
        let binary = discover_custom(cfg, &self.cfg);
        AdapterInfo {
            id: format!("custom:{}", self.cfg.name),
            name: format!("Custom {}", self.cfg.name),
            available: binary.is_some(),
            binary: binary.map(|p| p.display().to_string()),
            tools: self.tools(),
        }
    }
}

#[derive(Clone)]
pub struct AdapterRegistry {
    home: PathBuf,
    file_config: AdapterFileConfig,
    policy: AdapterPolicy,
    pool: Arc<BrowserPool>,
}

impl AdapterRegistry {
    pub fn new(home: PathBuf, policy: AdapterPolicy) -> Self {
        let file_config = load_adapter_config(&home);
        let pool = Arc::new(BrowserPool::new());
        pool.set_home(home.clone());
        Self {
            home,
            file_config,
            policy,
            pool,
        }
    }

    pub fn with_config(
        home: PathBuf,
        file_config: AdapterFileConfig,
        policy: AdapterPolicy,
    ) -> Self {
        let pool = Arc::new(BrowserPool::new());
        pool.set_home(home.clone());
        Self {
            home,
            file_config,
            policy,
            pool,
        }
    }

    pub fn with_config_and_pool(
        home: PathBuf,
        file_config: AdapterFileConfig,
        policy: AdapterPolicy,
        pool: Arc<BrowserPool>,
    ) -> Self {
        pool.set_home(home.clone());
        Self {
            home,
            file_config,
            policy,
            pool,
        }
    }

    pub(crate) fn select_session(&mut self, session: &str) -> Result<()> {
        if crate::host::load(&self.home)?.keep_login.contains(session) {
            self.pool = self.pool.for_login(session);
        }
        Ok(())
    }

    pub fn pool(&self) -> Arc<BrowserPool> {
        self.pool.clone()
    }

    pub fn enable_warm_browser(&self) {
        self.pool.enable();
        self.pool.start_idle_watcher();
    }

    pub fn set_browser_idle_ms(&self, idle_ms: u64) {
        self.pool.set_idle_ms(idle_ms);
    }

    pub async fn shutdown_warm_browser(&self) {
        self.pool.shutdown_logins(None).await;
        self.pool.shutdown().await;
    }

    pub fn policy(&self) -> &AdapterPolicy {
        &self.policy
    }

    pub fn set_policy(&mut self, policy: AdapterPolicy) {
        self.policy = policy;
    }

    pub fn list(&self) -> Vec<AdapterInfo> {
        let mut out = vec![
            BrowserAdapter.discover(&self.file_config),
            BlenderAdapter.discover(&self.file_config),
        ];
        for custom in &self.file_config.custom {
            out.push(
                CustomAdapter {
                    cfg: custom.clone(),
                }
                .discover(&self.file_config),
            );
        }
        // Catalog tools found on this PC but never installed as a portable copy.
        for detected in crate::tool_detect::detect_all(false) {
            if !detected.found || matches!(detected.name.as_str(), "blender" | "chrome") {
                continue;
            }
            if self.file_config.custom.iter().any(|c| c.name == detected.name) {
                continue;
            }
            if !crate::tools::builtin_catalog().iter().any(|e| e.name == detected.name) {
                continue;
            }
            out.push(AdapterInfo {
                id: format!("custom:{}", detected.name),
                name: format!("Custom {}", detected.name),
                available: detected.runnable,
                binary: detected.path.clone(),
                tools: vec!["headless_custom_run".into()],
            });
        }
        out
    }

    pub async fn run(
        &self,
        vfs: &Vfs,
        tool: &str,
        args: &Value,
        snapshot: bool,
        mounts: &MountTable,
    ) -> Result<AdapterRunResult> {
        match tool {
            "headless_browser_dump_dom"
            | "headless_browser_screenshot"
            | "headless_browser_pdf"
            | "headless_browser_page_map"
            | "headless_browser_observe" => {
                let result = self.run_browser(vfs, tool, args, snapshot, mounts).await?;
                self.maybe_close_browser(args).await;
                Ok(result)
            }
            "headless_browser_interact" => {
                let result = self
                    .run_browser_interact(vfs, args, snapshot, mounts)
                    .await?;
                self.maybe_close_browser(args).await;
                Ok(result)
            }
            "headless_browser_close" => {
                self.pool.shutdown().await;
                Ok(AdapterRunResult {
                    adapter: "browser".into(),
                    tool: "headless_browser_close".into(),
                    binary: String::new(),
                    args: Vec::new(),
                    status: 0,
                    stdout: "warm browser closed".into(),
                    stderr: String::new(),
                    outputs: Vec::new(),
                    host_outputs: Vec::new(),
                    snapshot_id: None,
                    duration_ms: 0,
                })
            }
            "headless_browser_list_tabs" => {
                let tabs = self.pool.list_live_tabs().await;
                Ok(AdapterRunResult {
                    adapter: "browser".into(),
                    tool: "headless_browser_list_tabs".into(),
                    binary: String::new(),
                    args: Vec::new(),
                    status: 0,
                    stdout: serde_json::to_string_pretty(&json!({ "tabs": tabs }))?,
                    stderr: String::new(),
                    outputs: Vec::new(),
                    host_outputs: Vec::new(),
                    snapshot_id: None,
                    duration_ms: 0,
                })
            }
            "headless_browser_close_tab" => {
                let name = arg_str(args, "tab")
                    .or_else(|| arg_str(args, "name"))
                    .ok_or_else(|| OsMiniError::Invalid("close_tab requires tab".into()))?;
                let closed = self.pool.close_live_tab(&name).await?;
                Ok(AdapterRunResult {
                    adapter: "browser".into(),
                    tool: "headless_browser_close_tab".into(),
                    binary: String::new(),
                    args: Vec::new(),
                    status: 0,
                    stdout: serde_json::to_string_pretty(&json!({
                        "tab": name,
                        "closed": closed
                    }))?,
                    stderr: String::new(),
                    outputs: Vec::new(),
                    host_outputs: Vec::new(),
                    snapshot_id: None,
                    duration_ms: 0,
                })
            }
            "headless_blender_render" | "headless_blender_python" => {
                self.run_blender(vfs, tool, args, snapshot, mounts).await
            }
            "headless_custom_run" => self.run_custom(vfs, args, snapshot, mounts).await,
            "visual_diff" => self.run_visual_diff(vfs, args),
            other => Err(OsMiniError::NotFound(format!("adapter tool {other}"))),
        }
    }

    fn run_visual_diff(&self, vfs: &Vfs, args: &Value) -> Result<AdapterRunResult> {
        let started = std::time::Instant::now();
        if let Some(image) = arg_str(args, "image") {
            let bytes = vfs.read(&image)?;
            let report = visual::blank_frame_check(&bytes)?;
            return Ok(AdapterRunResult {
                adapter: "visual".into(),
                tool: "visual_diff".into(),
                binary: String::new(),
                args: Vec::new(),
                status: 0,
                stdout: serde_json::to_string_pretty(&report)?,
                stderr: String::new(),
                outputs: Vec::new(),
                host_outputs: Vec::new(),
                snapshot_id: None,
                duration_ms: started.elapsed().as_millis() as u64,
            });
        }
        let before = arg_str(args, "before").ok_or_else(|| {
            OsMiniError::Invalid(
                "visual_diff needs before and after PNG paths, or image for a blank check".into(),
            )
        })?;
        let after = arg_str(args, "after")
            .ok_or_else(|| OsMiniError::Invalid("visual_diff needs an after PNG path".into()))?;
        let overlay = args
            .get("overlay")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut report = visual::visual_diff(&vfs.read(&before)?, &vfs.read(&after)?, overlay)?;
        let mut outputs = Vec::new();
        if overlay {
            if let Some(png) = report.overlay_png.take() {
                let output = arg_str(args, "output").unwrap_or_else(|| "diff-overlay.png".into());
                vfs.write(&output, &png)?;
                outputs.push(output);
            }
        }
        Ok(AdapterRunResult {
            adapter: "visual".into(),
            tool: "visual_diff".into(),
            binary: String::new(),
            args: Vec::new(),
            status: 0,
            stdout: serde_json::to_string_pretty(&report)?,
            stderr: String::new(),
            outputs,
            host_outputs: Vec::new(),
            snapshot_id: None,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn run_browser(
        &self,
        vfs: &Vfs,
        tool: &str,
        args: &Value,
        snapshot: bool,
        mounts: &MountTable,
    ) -> Result<AdapterRunResult> {
        if !self.policy.allow_browser {
            return Err(OsMiniError::Policy("browser adapter is disabled".into()));
        }
        let timeout_ms = self.adapter_timeout(args, "browser");
        let url_hint = arg_str(args, "url");
        let explicit_gpu = args["preset"] == "fast-webgl"
            || args.get("gpu").and_then(|v| v.as_bool()) == Some(true);
        let checkout = pool::TabCheckout {
            name: arg_str(args, "tab").filter(|s| !s.trim().is_empty()),
            url: url_hint.clone(),
            reuse_tab: args.get("reuse_tab").and_then(|v| v.as_bool()) == Some(true),
            explicit_launch_override: explicit_gpu,
        };
        let pinned = if !explicit_gpu && self.pool.is_enabled() {
            self.pool.live_tab_launch_state(&checkout).await
        } else {
            None
        };
        let mut args = if pinned.is_some() {
            args.clone()
        } else {
            site_profiles::apply_auto_to_args(&self.home, args, url_hint.as_deref())
        };
        if explicit_gpu {
            if let Some(obj) = args.as_object_mut() {
                obj.insert("_explicit_gpu".into(), Value::Bool(true));
            }
        }
        let mut launch = cdp::launch_opts_from_args(&args)?;
        let binary = if let Some((pinned_binary, pinned_launch)) = pinned {
            launch.gpu = pinned_launch.gpu;
            launch.ai_fast = pinned_launch.ai_fast;
            launch.swiftshader = pinned_launch.swiftshader;
            launch.cpu_renderer = pinned_launch.cpu_renderer;
            pinned_binary
        } else {
            discover_browser_for_launch(&self.file_config, &launch).ok_or_else(|| {
                OsMiniError::NotFound("no Chromium/Chrome/Edge binary discovered".into())
            })?
        };
        self.run_browser_cdp(
            vfs, tool, &args, snapshot, mounts, &binary, timeout_ms, launch,
        )
        .await
    }

    async fn run_browser_interact(
        &self,
        vfs: &Vfs,
        args: &Value,
        snapshot: bool,
        mounts: &MountTable,
    ) -> Result<AdapterRunResult> {
        if !self.policy.allow_browser {
            return Err(OsMiniError::Policy("browser adapter is disabled".into()));
        }
        let steps = cdp::parse_steps(args)?;
        let url_hint = steps
            .iter()
            .find_map(|step| step.url.clone())
            .or_else(|| arg_str(args, "url"));
        let explicit_gpu = args["preset"] == "fast-webgl"
            || args.get("gpu").and_then(|v| v.as_bool()) == Some(true);
        let checkout = pool::TabCheckout {
            name: arg_str(args, "tab").filter(|s| !s.trim().is_empty()),
            url: url_hint.clone(),
            reuse_tab: args.get("reuse_tab").and_then(|v| v.as_bool()) == Some(true),
            explicit_launch_override: explicit_gpu,
        };
        let pinned = if !explicit_gpu && self.pool.is_enabled() {
            self.pool.live_tab_launch_state(&checkout).await
        } else {
            None
        };
        let mut args_owned = if pinned.is_some() {
            args.clone()
        } else {
            site_profiles::apply_auto_to_args(&self.home, args, url_hint.as_deref())
        };
        if let (Some(url), Some(obj)) = (url_hint.as_ref(), args_owned.as_object_mut()) {
            obj.entry("url")
                .or_insert_with(|| Value::String(url.clone()));
        }
        if explicit_gpu {
            if let Some(obj) = args_owned.as_object_mut() {
                obj.insert("_explicit_gpu".into(), Value::Bool(true));
            }
        }
        let roots = host_output::HostRoots::for_session(vfs, mounts);
        qa::prepare(&mut args_owned, &roots, vfs)?;
        let args = &args_owned;
        let mut launch = cdp::launch_opts_from_args(args)?;
        let binary = if let Some((pinned_binary, pinned_launch)) = pinned {
            launch.gpu = pinned_launch.gpu;
            launch.ai_fast = pinned_launch.ai_fast;
            launch.swiftshader = pinned_launch.swiftshader;
            launch.cpu_renderer = pinned_launch.cpu_renderer;
            pinned_binary
        } else {
            discover_browser_for_launch(&self.file_config, &launch).ok_or_else(|| {
                OsMiniError::NotFound("no Chromium/Chrome/Edge binary discovered".into())
            })?
        };
        let mut options =
            cdp::InteractOptions::from_args(args, self.adapter_timeout(args, "browser"))?;
        qa::restore(args, &roots, vfs, &mut options)?;
        // Caller's timeout_ms (or a default raised to cover max_ms) for the whole call.
        let timeout_ms = options.timeout_ms;
        if args.get("output_host").is_some() {
            return Err(OsMiniError::Invalid(
                "headless_browser_interact takes output_host on screenshot, dump_dom and save_storage steps".into(),
            ));
        }
        let url_overrides = load_url_overrides(vfs, mounts, &options.url_overrides)?;
        let write_host = |raw: &str, bytes: &[u8]| -> Result<String> {
            Ok(roots.write(raw, bytes, Some(vfs))?.display().to_string())
        };
        let stage = StageDir::create_short()?;
        link_mounts_into_stage(&stage, mounts)?;
        let started = std::time::Instant::now();
        let deadline = options.max_ms.and_then(|ms| {
            tokio::time::Instant::from_std(started).checked_add(Duration::from_millis(ms))
        });
        let mut progress = cdp::Progress::default();
        let mut opened = None;
        let mut connect_ms = 0;
        let run_call = async {
            if deadline.is_some_and(|end| tokio::time::Instant::now() >= end) {
                return Ok(());
            }
            opened = Some(
                self.open_cdp_session(
                    &binary,
                    launch.clone(),
                    options.viewport,
                    timeout_ms,
                    &stage,
                    args,
                )
                .await?,
            );
            let session = opened.as_mut().unwrap();
            let connect_started = std::time::Instant::now();
            let page = session.connect_page().await?;
            let can_defer = session.can_defer_telemetry();
            let client = session.page.insert(page);
            connect_ms = connect_started.elapsed().as_millis() as u64;
            let resolve_html = |path: &str| resolve_input_file(vfs, mounts, &stage, path);
            let ctx = cdp::InteractContext {
                home: &self.home,
                max_output_bytes: self.policy.max_output_bytes,
                vfs,
                resolve_html: &resolve_html,
                write_host: Some(&write_host),
                url_overrides: &url_overrides,
            };
            let run = cdp::run_steps(client, &ctx, &steps, &options, &mut progress, deadline);
            let result = run.await;
            if site_profiles::auto_enabled(args) {
                if let Some(url) = url_hint.as_deref() {
                    if site_profiles::should_collect_telemetry(&self.home, url, session.reused_live)
                    {
                        if can_defer {
                            session.deferred_telemetry = Some(pool::BackgroundTelemetry {
                                home: self.home.clone(),
                                url: url.to_string(),
                                elapsed_ms: started.elapsed().as_millis() as u64,
                            });
                        } else if let Ok(Ok(value)) = tokio::time::timeout(
                            Duration::from_millis(120),
                            client.evaluate(site_profiles::telemetry_script()),
                        )
                        .await
                        {
                            if let Some(telemetry) = site_profiles::parse_telemetry(
                                &value,
                                started.elapsed().as_millis() as u64,
                            ) {
                                let _ = site_profiles::record_run(
                                    &self.home,
                                    url,
                                    &telemetry,
                                    cfg!(windows),
                                    site_profiles::detect_hardware_gpu(),
                                );
                            }
                        }
                    }
                }
            }
            let known_url = client.last_known_url().to_string();
            session.current_url = if !cdp::is_blank_url(&known_url) {
                known_url
            } else if !session.current_url.is_empty() {
                session.current_url.clone()
            } else if session.live {
                client.current_url().await.unwrap_or_default()
            } else {
                known_url
            };
            result
        };
        let hard_end =
            tokio::time::Instant::from_std(started) + Duration::from_millis(timeout_ms.max(1));
        let outcome = match deadline {
            Some(end) if end <= hard_end => tokio::time::timeout_at(end, run_call).await.ok(),
            _ => Some(
                tokio::time::timeout_at(hard_end, run_call)
                    .await
                    .unwrap_or(Err(OsMiniError::Timeout(timeout_ms))),
            ),
        };
        let timed_out =
            outcome.is_none() || deadline.is_some_and(|end| tokio::time::Instant::now() >= end);
        let mut logs = cdp::empty_logs(&options);
        let mut cmd_args = Vec::new();
        let mut profile_mode = String::new();
        let mut launch_ms = started.elapsed().as_millis() as u64;
        let mut exported = Ok(None);
        let mut override_hits = 0;
        if let Some(mut session) = opened {
            cmd_args = session.cmd_args.clone();
            profile_mode = session.profile_mode.clone();
            launch_ms = session.browser_launch_ms;
            if let Some(client) = session.page.as_mut() {
                if let Some(path) = args["state_out"].as_str().filter(|_| {
                    matches!(
                        outcome,
                        None | Some(Ok(())) | Some(Err(OsMiniError::Timeout(_)))
                    )
                }) {
                    exported = qa::export(client, &roots, vfs, path).await;
                }
                override_hits = client.take_override_hits();
                if timed_out || matches!(outcome, Some(Ok(()))) {
                    logs = client.take_logs(&options);
                }
            }
            match &outcome {
                // Timeout or max_ms cancellation: the CDP client may be mid-command,
                // so discard the tab instead of handing a desynced client back.
                _ if timed_out || exported.is_err() => session.discard().await,
                Some(Err(OsMiniError::Timeout(_))) => session.discard().await,
                Some(Err(_)) => {
                    // Other errors: release the tab (busy cleared) but reconnect
                    // next time rather than reuse this client.
                    session.page.take();
                    session.close().await;
                }
                _ => session.close().await,
            }
        }
        let input_error = if timed_out {
            None
        } else {
            match outcome.unwrap() {
                Err(OsMiniError::BrowserInput(v)) => Some(v),
                result => {
                    result?;
                    None
                }
            }
        };
        if options.max_ms.is_some() {
            logs["timed_out"] = json!(timed_out);
        }
        let cdp::Progress {
            results: mut step_results,
            outputs,
            dom: last_dom,
        } = progress;
        for step in steps.iter().take(step_results.len()) {
            if step.action == "list_tabs" {
                let tabs = self.pool.list_live_tabs().await;
                if let Some(result) = step_results.iter_mut().find(|r| r.action == "list_tabs") {
                    result.value = Some(json!({ "tabs": tabs }));
                }
            }
            if step.action == "close_tab" {
                let name = step
                    .text
                    .clone()
                    .or_else(|| arg_str(args, "tab"))
                    .unwrap_or_default();
                let closed = if name.is_empty() {
                    false
                } else {
                    self.pool.close_live_tab(&name).await.unwrap_or(false)
                };
                if let Some(result) = step_results.iter_mut().find(|r| r.action == "close_tab") {
                    result.value = Some(json!({ "tab": name, "closed": closed }));
                }
            }
        }
        let snapshot_id = maybe_snapshot(vfs, snapshot)?;
        let timings = browser_phase_timings(
            &profile_mode,
            launch_ms,
            connect_ms,
            &step_results,
            started.elapsed().as_millis() as u64,
        );
        let screenshots: Vec<String> = step_results
            .iter()
            .filter(|step| step.action == "screenshot")
            .filter_map(|step| step.output.clone())
            .collect();
        let mut host_outputs: Vec<String> = step_results
            .iter()
            .filter_map(|step| step.output_host.clone())
            .collect();
        if input_error.is_none() {
            if let Some(path) = exported? {
                host_outputs.push(path);
            }
        }
        let mut body = json!({"steps":step_results,"dom":last_dom,"screenshots":screenshots,"outputs":outputs,"timings":timings});
        if !host_outputs.is_empty() {
            body["host_outputs"] = json!(host_outputs);
        }
        if !url_overrides.is_empty() {
            body["url_overrides"] = json!({
                "rules": url_overrides
                    .iter()
                    .map(|o| json!({"pattern": o.pattern, "path": o.path, "content_type": o.content_type}))
                    .collect::<Vec<_>>(),
                "hits": override_hits,
            });
        }
        if let Value::Object(fields) = logs {
            body.as_object_mut().unwrap().extend(fields);
        }
        Ok(AdapterRunResult {
            adapter: "browser".into(),
            tool: "headless_browser_interact".into(),
            binary: binary.display().to_string(),
            args: cmd_args,
            status: 0,
            stdout: serde_json::to_string_pretty(input_error.as_ref().unwrap_or(&body))?,
            stderr: String::new(),
            outputs,
            host_outputs,
            snapshot_id,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn run_browser_cdp(
        &self,
        vfs: &Vfs,
        tool: &str,
        args: &Value,
        snapshot: bool,
        mounts: &MountTable,
        binary: &Path,
        timeout_ms: u64,
        launch: browser::BrowserLaunchOpts,
    ) -> Result<AdapterRunResult> {
        let stage = StageDir::create_short()?;
        link_mounts_into_stage(&stage, mounts)?;
        let target = resolve_browser_target(vfs, mounts, &stage, args)?;
        let host_roots = host_output::HostRoots::for_session(vfs, mounts);
        let mut normalized = args.clone();
        qa::prepare(&mut normalized, &host_roots, vfs)?;
        let options = cdp::InteractOptions::from_args(&normalized, timeout_ms)?;
        let timeout_ms = options.timeout_ms;
        let url_overrides = load_url_overrides(vfs, mounts, &options.url_overrides)?;
        if tool == "headless_browser_screenshot" {
            if let Some(path) = qa::screenshot_path(args) {
                if let Some(rel) = path.strip_prefix("vfs://") {
                    normalized["output"] = json!(rel);
                } else {
                    normalized["output_host"] = json!(path);
                }
            }
        }
        let args = &normalized;
        let output_host = arg_str(args, "output_host").filter(|p| !p.trim().is_empty());
        if output_host.is_some()
            && !matches!(
                tool,
                "headless_browser_screenshot" | "headless_browser_dump_dom" | "headless_browser_pdf"
            )
        {
            return Err(OsMiniError::Invalid(format!(
                "output_host is supported by screenshot, dump_dom and pdf, not {tool}"
            )));
        }
        // output_host is a host path (sandboxed); output stays a session VFS path.
        let write_outputs = |default_vfs: Option<&str>,
                             bytes: &[u8]|
         -> Result<(Vec<String>, Option<String>)> {
            let host = match output_host.as_deref() {
                Some(raw) => Some(host_roots.write(raw, bytes, Some(vfs))?.display().to_string()),
                None => None,
            };
            let vfs_path = arg_str(args, "output")
                .or_else(|| host.is_none().then(|| default_vfs.map(str::to_owned)).flatten());
            if let Some(path) = &vfs_path {
                vfs.write(path, bytes)?;
            }
            Ok((vfs_path.into_iter().collect(), host))
        };
        let mut host_written = None;
        let started = std::time::Instant::now();
        let hard_end =
            tokio::time::Instant::from_std(started) + Duration::from_millis(timeout_ms.max(1));
        let mut session = tokio::time::timeout_at(
            hard_end,
            self.open_cdp_session(
                binary,
                launch.clone(),
                options.viewport,
                timeout_ms,
                &stage,
                args,
            ),
        )
        .await
        .map_err(|_| OsMiniError::Timeout(timeout_ms))??;
        let cmd_args = session.cmd_args.clone();
        let profile_mode = session.profile_mode.clone();
        let launch_ms = session.browser_launch_ms;
        let session_live_name = session.live_name.clone();
        let work = async {
            let connect_started = std::time::Instant::now();
            let mut client = session.connect_page().await?;
            let connect_ms = connect_started.elapsed().as_millis() as u64;
            let need_network = options.wait_until == browser::WaitUntil::NetworkIdle
                || !options.launch.block_urls.is_empty();
            client
                .prepare_page_for(
                    options.viewport,
                    &options.init_scripts,
                    &options.launch,
                    need_network,
                )
                .await?;
            client.set_url_overrides(url_overrides.clone()).await?;
            let nav_started = std::time::Instant::now();
            let skipped = if session.live && !live_tabs::force_reload(args) {
                let current = if !cdp::is_blank_url(client.last_known_url()) {
                    client.last_known_url().to_string()
                } else if session.reused_live && !session.current_url.is_empty() {
                    session.current_url.clone()
                } else {
                    client.current_url().await.unwrap_or_default()
                };
                live_tabs::should_skip_navigate(session.live, false, &current, &target)
            } else {
                false
            };
            if !skipped {
                client
                    .navigate_and_wait(&target, options.wait_until, options.nav_timeout_ms())
                    .await?;
            }
            let navigate_ms = nav_started.elapsed().as_millis() as u64;
            let wait_started = std::time::Instant::now();
            if options.wait_ms > 0 {
                if client.url_overrides_active() {
                    // Keep answering intercepted requests during the fixed wait.
                    client
                        .collect_until(Instant::now() + Duration::from_millis(options.wait_ms))
                        .await;
                } else {
                    cdp::host_sleep_ms(options.wait_ms).await;
                }
            }
            if options.launch.wait_stable {
                cdp::wait_for_stable_frame(&mut client, options.launch.wait_stable_timeout_ms)
                    .await?;
            }
            let wait_ms = wait_started.elapsed().as_millis() as u64;
            let shot_started = std::time::Instant::now();
            let captured = match tool {
                "headless_browser_dump_dom" => {
                    let html = client
                        .evaluate(
                            "document.documentElement ? document.documentElement.outerHTML : ''",
                        )
                        .await?;
                    (html.as_str().unwrap_or("").to_string(), Vec::new())
                }
                "headless_browser_screenshot" => {
                    let bytes = client.capture_png().await?;
                    let (saved, host) = write_outputs(Some("screenshot.png"), &bytes)?;
                    host_written = host;
                    let stdout = screenshot_extras(vfs, args, &bytes)?;
                    (stdout, saved)
                }
                "headless_browser_page_map" | "headless_browser_observe" => {
                    let elements = cdp::extract_page_map(&mut client).await?;
                    let mut payload = page_map::page_map_payload(&elements);
                    let mut saved = Vec::new();
                    if tool == "headless_browser_observe"
                        || args.get("check_blank").and_then(|v| v.as_bool()) == Some(true)
                    {
                        let png = client.capture_png().await?;
                        let blank = visual::blank_frame_check(&png)?;
                        if let Some(obj) = payload.as_object_mut() {
                            obj.insert("blank".into(), serde_json::to_value(blank)?);
                        }
                        if args.get("save_screenshot").and_then(|v| v.as_bool()) == Some(true) {
                            let output =
                                arg_str(args, "output").unwrap_or_else(|| "observe.png".into());
                            vfs.write(&output, &png)?;
                            saved.push(output);
                        }
                    }
                    if saved.is_empty() {
                        if let Some(path) = arg_str(args, "output") {
                            vfs.write(&path, serde_json::to_string_pretty(&payload)?.as_bytes())?;
                            saved.push(path);
                        }
                    }
                    (serde_json::to_string_pretty(&payload)?, saved)
                }
                "headless_browser_pdf" => {
                    let bytes = client.print_pdf().await?;
                    let (saved, host) = write_outputs(Some("page.pdf"), &bytes)?;
                    host_written = host;
                    (String::new(), saved)
                }
                _ => unreachable!(),
            };
            let screenshot_ms = if tool == "headless_browser_screenshot" {
                shot_started.elapsed().as_millis() as u64
            } else {
                0
            };
            if site_profiles::auto_enabled(args)
                && site_profiles::should_collect_telemetry(&self.home, &target, session.reused_live)
            {
                if session.can_defer_telemetry() {
                    session.deferred_telemetry = Some(pool::BackgroundTelemetry {
                        home: self.home.clone(),
                        url: target.clone(),
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    });
                } else if let Ok(Ok(value)) = tokio::time::timeout(
                    Duration::from_millis(120),
                    client.evaluate(site_profiles::telemetry_script()),
                )
                .await
                {
                    if let Some(telemetry) =
                        site_profiles::parse_telemetry(&value, started.elapsed().as_millis() as u64)
                    {
                        let _ = site_profiles::record_run(
                            &self.home,
                            &target,
                            &telemetry,
                            cfg!(windows),
                            site_profiles::detect_hardware_gpu(),
                        );
                    }
                }
            }
            let known_url = client.last_known_url().to_string();
            session.current_url = if !cdp::is_blank_url(&known_url) {
                known_url
            } else {
                target.clone()
            };
            session.page = Some(client);
            Ok::<_, OsMiniError>((
                captured,
                connect_ms,
                navigate_ms,
                wait_ms,
                screenshot_ms,
                skipped,
            ))
        };
        let outcome = match tokio::time::timeout_at(hard_end, work).await {
            Ok(outcome) => outcome,
            Err(_) => {
                // The client may be mid-command: free the tab now, never reuse it.
                session.discard().await;
                return Err(OsMiniError::Timeout(timeout_ms));
            }
        };
        session.close().await;
        let ((stdout, mut saved), connect_ms, navigate_ms, wait_ms, screenshot_ms, skipped) =
            outcome?;
        if tool == "headless_browser_dump_dom" {
            if output_host.is_some() || arg_str(args, "output").is_some() {
                let (paths, host) = write_outputs(None, stdout.as_bytes())?;
                saved.extend(paths);
                host_written = host;
            }
        }
        let snapshot_id = maybe_snapshot(vfs, snapshot)?;
        let total_ms = started.elapsed().as_millis() as u64;
        let timings = json!({
            "profile_mode": profile_mode,
            "browser_launch_ms": launch_ms,
            "cdp_connect_ms": connect_ms,
            "navigate_ms": navigate_ms,
            "wait_ms": wait_ms,
            "screenshot_ms": screenshot_ms,
            "total_ms": total_ms,
            "skipped_navigate": skipped,
            "live_tab": session_live_name,
        });
        let stdout = attach_timings(tool, stdout, &timings, launch.timings)?;
        Ok(AdapterRunResult {
            adapter: "browser".into(),
            tool: tool.into(),
            binary: binary.display().to_string(),
            args: cmd_args,
            status: 0,
            stdout,
            stderr: String::new(),
            outputs: saved,
            host_outputs: host_written.into_iter().collect(),
            snapshot_id,
            duration_ms: total_ms,
        })
    }

    async fn open_cdp_session(
        &self,
        binary: &Path,
        launch: browser::BrowserLaunchOpts,
        viewport: browser::Viewport,
        timeout_ms: u64,
        stage: &StageDir,
        args: &Value,
    ) -> Result<CdpSession> {
        let launch_started = std::time::Instant::now();
        if self.pool.is_enabled() && !launch.fresh_profile {
            let url = arg_str(args, "url");
            let checkout = pool::TabCheckout {
                name: arg_str(args, "tab").filter(|s| !s.trim().is_empty()),
                url,
                reuse_tab: args.get("reuse_tab").and_then(|v| v.as_bool()) == Some(true),
                explicit_launch_override: args
                    .get("_explicit_gpu")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            };
            let mut warm = self
                .pool
                .acquire_tab_for(binary, launch.clone(), viewport, timeout_ms, checkout)
                .await?;
            if let Some(client) = warm.page.as_mut() {
                if client.last_known_url().is_empty() && !warm.current_url.is_empty() {
                    client.set_last_known_url(warm.current_url.clone());
                }
            }
            return Ok(CdpSession {
                page_ws: warm.page_ws,
                cmd_args: browser::interactive_args_for(
                    &warm.profile,
                    &launch,
                    viewport,
                    profile::is_headless_shell_binary(binary),
                ),
                child: None,
                pool: Some(self.pool.clone()),
                port: Some(warm.port),
                target_id: Some(warm.target_id),
                extra_tab: warm.extra,
                page: warm.page,
                tab_checked_out: true,
                profile_lease: None,
                profile_mode: format!("warm-{}", browser_profile_mode(&launch)),
                browser_launch_ms: launch_started.elapsed().as_millis() as u64,
                live: warm.live,
                live_name: warm.live_name,
                reused_live: warm.reused_live,
                current_url: warm.current_url,
                deferred_telemetry: None,
            });
        }
        let lease = self.pool.acquire_profile(&launch)?;
        let profile = lease.dir.clone();
        let profile_mode = lease.profile_mode_label();
        let cmd_args = browser::interactive_args_for(
            &profile,
            &launch,
            viewport,
            profile::is_headless_shell_binary(binary),
        );
        let vk_icd = crate::adapters::vrooom::browser_vk_icd_manifest(&launch);
        let mut child = spawn_browser_daemon(binary, &cmd_args, &stage.path, vk_icd.as_deref())?;
        let ready = match wait_for_browser_ready(&mut child, &profile, timeout_ms).await {
            Ok(ready) => ready,
            Err(err) => {
                kill_process_tree(&mut child).await;
                let _ = child.wait().await;
                drop(lease);
                return Err(err);
            }
        };
        let (page_ws, attached_page) = match connect_one_shot_page(&ready).await {
            Ok(pair) => pair,
            Err(err) => {
                kill_process_tree(&mut child).await;
                let _ = child.wait().await;
                drop(lease);
                return Err(err);
            }
        };
        Ok(CdpSession {
            page_ws,
            cmd_args,
            child: Some(child),
            pool: None,
            port: Some(ready.port),
            target_id: None,
            extra_tab: false,
            page: attached_page,
            tab_checked_out: false,
            profile_lease: Some(lease),
            profile_mode,
            browser_launch_ms: launch_started.elapsed().as_millis() as u64,
            live: false,
            live_name: None,
            reused_live: false,
            current_url: String::new(),
            deferred_telemetry: None,
        })
    }

    async fn maybe_close_browser(&self, args: &Value) {
        if args.get("close_browser").and_then(|v| v.as_bool()) == Some(true) {
            self.pool.shutdown().await;
        } else if self.pool.is_enabled() {
            self.pool.release().await;
        }
    }

    async fn run_blender(
        &self,
        vfs: &Vfs,
        tool: &str,
        args: &Value,
        snapshot: bool,
        mounts: &MountTable,
    ) -> Result<AdapterRunResult> {
        if !self.policy.allow_blender {
            return Err(OsMiniError::Policy("blender adapter is disabled".into()));
        }
        let binary = discover_blender(&self.file_config);
        if binary.is_none() {
            if let Some(message) = crate::tool_detect::unavailable_for("blender") {
                let explicit_remote = args["remote"] == true || args.get("peer").is_some();
                let can_use_remote = tool == "headless_blender_render"
                    && (explicit_remote || !crate::servers::peers_empty(&self.home));
                if !can_use_remote {
                    return Err(OsMiniError::Other(message));
                }
            }
        }
        let stage = StageDir::create(&self.runs_root())?;
        let timeout_ms = self.adapter_timeout(args, "blender");
        let output = arg_str(args, "output").unwrap_or_else(|| "render.png".into());

        let explicit_remote = args["remote"] == true || args.get("peer").is_some();
        let remote = crate::servers::should_route_render_remotely(
            explicit_remote,
            args["local_cpu"] == true,
            binary.is_some(),
            crate::servers::local_has_gpu(),
            !crate::servers::peers_empty(&self.home),
        );
        if remote && tool == "headless_blender_python" {
            if binary.is_some() && !explicit_remote {
                // Scripts stay on this computer when Blender is installed here.
            } else {
                return Err(OsMiniError::msg(
                    "Blender scripts cannot be sent to another computer. Only rendering a .blend file can run on a linked PC.",
                ));
            }
        }
        let remote = remote && tool == "headless_blender_render";
        let Some(binary) = binary.filter(|_| !remote) else {
            let mut inputs = Vec::new();
            let mut job = args.clone();
            for key in ["scene", "script"] {
                if let Some(path) = arg_str(args, key) {
                    let file = resolve_input_file(vfs, mounts, &stage, &path)?;
                    let name = path.replace('\\', "/");
                    job[key] = json!(name);
                    inputs.push((name, file));
                }
            }
            let output = output.replace('\\', "/");
            job["output"] = json!(output);
            let home = self.home.clone();
            let tool_name = tool.to_owned();
            let out = stage.path.join("remote-output");
            let result = tokio::task::spawn_blocking(move || {
                crate::servers::run_remote_blender(
                    &home, job["peer"].as_str(), &tool_name, &job, &inputs, &out,
                )
            })
            .await
            .map_err(|e| OsMiniError::Other(e.to_string()))??;
            if result["ok"] != true {
                return Err(OsMiniError::msg(format!(
                    "Remote Blender failed: {}", result["stderr"].as_str().unwrap_or_default()
                )));
            }
            let names = string_array(&result, "outputs");
            let single_frame = names.iter().filter(|s| crate::servers::is_render_frame(&output, s)).count() == 1
                && !names.contains(&output);
            let mut outputs = Vec::new();
            for name in &names {
                let dest = if single_frame && crate::servers::is_render_frame(&output, name) {
                    &output
                } else {
                    name
                };
                let file = stage.path.join("remote-output").join(name);
                stage.import_file(vfs, &file, dest, self.policy.max_output_bytes)?;
                outputs.push(dest.clone());
            }
            return Ok(AdapterRunResult {
                adapter: "blender".into(),
                tool: tool.into(),
                binary: format!("remote:{}", result["peer"].as_str().unwrap_or("PC")),
                args: Vec::new(),
                status: 0,
                stdout: result["stdout"].as_str().unwrap_or_default().into(),
                stderr: result["stderr"].as_str().unwrap_or_default().into(),
                outputs,
                host_outputs: Vec::new(),
                snapshot_id: maybe_snapshot(vfs, snapshot)?,
                duration_ms: result["duration_ms"].as_u64().unwrap_or_default(),
            });
        };
        link_mounts_into_stage(&stage, mounts)?;
        let cmd_args = if tool == "headless_blender_render" {
            let scene = arg_str(args, "scene")
                .ok_or_else(|| OsMiniError::Invalid("missing scene".into()))?;
            let staged_scene = resolve_input_file(vfs, mounts, &stage, &scene)?;
            let staged_out = stage.path.join(&output);
            if let Some(parent) = staged_out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let opts = blender::BlenderRenderOpts::from_args(args)?;
            let bootstrap = if opts.needs_bootstrap() {
                let path = stage.path.join("osminiai_blender_bootstrap.py");
                std::fs::write(&path, blender::bootstrap_script(&opts))?;
                Some(path)
            } else {
                None
            };
            blender::render_args_with(&staged_scene, &staged_out, &opts, bootstrap.as_deref())
        } else {
            let script = arg_str(args, "script")
                .ok_or_else(|| OsMiniError::Invalid("missing script".into()))?;
            let staged_script = resolve_input_file(vfs, mounts, &stage, &script)?;
            let staged_scene = if let Some(scene) = arg_str(args, "scene") {
                Some(resolve_input_file(vfs, mounts, &stage, &scene)?)
            } else {
                None
            };
            let extra = string_array(args, "args");
            blender::python_args(staged_scene.as_deref(), &staged_script, &extra)
        };

        let started = std::time::Instant::now();
        let exec = spawn_headless(
            &binary,
            &cmd_args,
            &stage.path,
            timeout_ms,
            self.policy.stdout_limit,
            self.policy.stderr_limit,
        )
        .await?;

        let mut outputs = Vec::new();
        let staged_out = stage.path.join(&output);
        if staged_out.exists() {
            stage.import_file(vfs, &staged_out, &output, self.policy.max_output_bytes)?;
            outputs.push(output.clone());
        } else {
            // Blender often appends frame numbers: render.png0001.png
            let found = find_prefixed_outputs(&stage.path, &output);
            if found.len() == 1 {
                stage.import_file(vfs, &found[0], &output, self.policy.max_output_bytes)?;
                outputs.push(output.clone());
            } else {
                for path in found {
                    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                        stage.import_file(vfs, &path, name, self.policy.max_output_bytes)?;
                        outputs.push(name.to_string());
                    }
                }
            }
        }
        for extra in string_array(args, "outputs") {
            let imported = stage.import_outputs(vfs, &[extra], self.policy.max_output_bytes)?;
            outputs.extend(imported);
        }

        let snapshot_id = maybe_snapshot(vfs, snapshot)?;
        Ok(AdapterRunResult {
            adapter: "blender".into(),
            tool: tool.into(),
            binary: binary.display().to_string(),
            args: cmd_args,
            status: exec.status,
            stdout: exec.stdout,
            stderr: exec.stderr,
            outputs,
            host_outputs: Vec::new(),
            snapshot_id,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn run_custom(
        &self,
        vfs: &Vfs,
        args: &Value,
        snapshot: bool,
        mounts: &MountTable,
    ) -> Result<AdapterRunResult> {
        if !self.policy.allow_custom {
            return Err(OsMiniError::Policy("custom adapters are disabled".into()));
        }
        let name = arg_str(args, "name")
            .ok_or_else(|| OsMiniError::Invalid("missing custom adapter name".into()))?;
        let cfg = self
            .file_config
            .custom
            .iter()
            .find(|c| c.name == name)
            .cloned()
            .or_else(|| detected_catalog_adapter(&name))
            .ok_or_else(|| match crate::tool_detect::unavailable_for(&name) {
                Some(message) => OsMiniError::Other(message),
                None => OsMiniError::NotFound(format!("custom adapter {name}")),
            })?;
        let binary = discover_custom(&self.file_config, &cfg)
            .ok_or_else(|| match crate::tool_detect::unavailable_for(&name) {
                Some(message) => OsMiniError::Other(message),
                None => OsMiniError::NotFound(format!("binary for custom adapter {name}")),
            })?;
        let cmd_args = string_array(args, "args");
        custom::check_custom_args(&cfg, &cmd_args)?;

        let stage = StageDir::create(&self.runs_root())?;
        link_mounts_into_stage(&stage, mounts)?;
        if args.get("stage_workspace").and_then(|v| v.as_bool()) == Some(true) {
            stage.stage_workspace(vfs)?;
        }
        for input in string_array(args, "inputs") {
            if MountTable::is_mount_path(&input) {
                let host = mounts.resolve_existing(&input)?;
                let dest = stage.path.join(input.replace('\\', "/"));
                if host.is_dir() {
                    crate::mounts::link_dir(&host, &dest)?;
                } else {
                    if let Some(parent) = dest.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    crate::mounts::link_file(&host, &dest)?;
                }
            } else {
                stage.stage_file(vfs, &input)?;
            }
        }

        let timeout_ms = arg_u64(args, "timeout_ms")
            .or(cfg.timeout_ms)
            .or_else(|| self.file_config.timeouts.get("custom").copied())
            .or_else(|| self.file_config.timeouts.get(&name).copied())
            .unwrap_or(self.policy.timeout_ms);
        let started = std::time::Instant::now();
        let exec = spawn_headless(
            &binary,
            &cmd_args,
            &stage.path,
            timeout_ms,
            self.policy.stdout_limit,
            self.policy.stderr_limit,
        )
        .await?;

        let mut outputs = stage.import_outputs(
            vfs,
            &string_array(args, "outputs"),
            self.policy.max_output_bytes,
        )?;
        if outputs.is_empty() && args.get("import_new").and_then(|v| v.as_bool()) == Some(true) {
            for file in stage.collect_new_files(&[]) {
                if let Ok(rel) = file.strip_prefix(&stage.path) {
                    let vfs_path = rel.to_string_lossy().replace('\\', "/");
                    if vfs_path.starts_with("chrome-profile") {
                        continue;
                    }
                    stage.import_file(vfs, &file, &vfs_path, self.policy.max_output_bytes)?;
                    outputs.push(vfs_path);
                }
            }
        }

        let snapshot_id = maybe_snapshot(vfs, snapshot)?;
        Ok(AdapterRunResult {
            adapter: format!("custom:{name}"),
            tool: "headless_custom_run".into(),
            binary: binary.display().to_string(),
            args: cmd_args,
            status: exec.status,
            stdout: exec.stdout,
            stderr: exec.stderr,
            outputs,
            host_outputs: Vec::new(),
            snapshot_id,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    fn runs_root(&self) -> PathBuf {
        self.home.join("adapter-runs")
    }

    fn adapter_timeout(&self, args: &Value, adapter: &str) -> u64 {
        arg_u64(args, "timeout_ms")
            .or_else(|| self.file_config.timeouts.get(adapter).copied())
            .unwrap_or(self.policy.timeout_ms)
    }

    pub fn file_config(&self) -> &AdapterFileConfig {
        &self.file_config
    }
}

struct CdpSession {
    page_ws: String,
    cmd_args: Vec<String>,
    child: Option<Child>,
    pool: Option<Arc<BrowserPool>>,
    port: Option<u16>,
    target_id: Option<String>,
    extra_tab: bool,
    page: Option<cdp::CdpClient>,
    tab_checked_out: bool,
    profile_lease: Option<profile::ProfileLease>,
    profile_mode: String,
    browser_launch_ms: u64,
    live: bool,
    live_name: Option<String>,
    reused_live: bool,
    current_url: String,
    deferred_telemetry: Option<pool::BackgroundTelemetry>,
}

impl CdpSession {
    fn can_defer_telemetry(&self) -> bool {
        self.tab_checked_out && self.pool.is_some() && !self.live && !self.extra_tab
    }

    async fn connect_page(&mut self) -> Result<cdp::CdpClient> {
        if let Some(client) = self.page.take() {
            return Ok(client);
        }
        match cdp::CdpClient::connect(&self.page_ws).await {
            Ok(client) => Ok(client),
            Err(err) => {
                if let Some(pool) = &self.pool {
                    pool.release_tab(self.target_id.as_deref(), self.extra_tab, None)
                        .await;
                    self.tab_checked_out = false;
                    if let Ok(warm) = pool.recover_tab().await {
                        self.page_ws = warm.page_ws;
                        self.port = Some(warm.port);
                        self.target_id = Some(warm.target_id);
                        self.extra_tab = warm.extra;
                        self.tab_checked_out = true;
                        return cdp::CdpClient::connect(&self.page_ws).await;
                    }
                }
                Err(err)
            }
        }
    }

    /// Give the checked-out tab back without reusing its CDP client or page:
    /// used after a timeout, max_ms cancellation, or a CDP error that may have
    /// left the client desynchronized. The tab name is free immediately.
    async fn discard(mut self) {
        self.page.take();
        self.deferred_telemetry.take();
        if self.tab_checked_out {
            if let Some(pool) = &self.pool {
                pool.discard_tab(self.live_name.as_deref(), self.target_id.as_deref())
                    .await;
            }
            self.tab_checked_out = false;
        }
        self.close().await;
    }

    async fn close(mut self) {
        // Watch screen: remember which agent used the browser and keep a picture
        // of the page before the tab is handed back (only for agent tool calls).
        if crate::watch::current_agent().is_some() && self.current_url != "about:blank" {
            crate::watch::note_browser_use(&self.current_url, self.live_name.as_deref());
            if let Ok(Ok(mut client)) = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                cdp::CdpClient::connect(&self.page_ws),
            )
            .await
            {
                if let Ok(Ok(bytes)) = tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    client.capture_jpeg(55),
                )
                .await
                {
                    crate::watch::note_browser_frame(bytes);
                }
            }
        }
        if self.tab_checked_out {
            if let Some(pool) = &self.pool {
                pool.release_live_tab_with_telemetry(
                    self.target_id.as_deref(),
                    self.extra_tab,
                    self.page.take(),
                    self.live_name.as_deref(),
                    Some(self.current_url.as_str()),
                    self.deferred_telemetry.take(),
                )
                .await;
            }
            self.tab_checked_out = false;
        }
        if let Some(mut child) = self.child.take() {
            if self.profile_mode == "persistent-login" {
                if let Some(port) = self.port { login::close(&mut child, port).await; }
            }
            if child.try_wait().ok().flatten().is_none() { kill_process_tree(&mut child).await; }
            let _ = child.wait().await;
        }
        self.profile_lease.take();
    }
}

/// Drop guard: a cancelled interact/screenshot future (caller timeout, client
/// disconnect, max_ms) skips `close()`. Never leave the named tab busy: reap it
/// so the next call with the same `--tab` succeeds instead of waiting for idle
/// expiry, and stop a one-shot browser that would otherwise be orphaned.
impl Drop for CdpSession {
    fn drop(&mut self) {
        if self.tab_checked_out {
            self.tab_checked_out = false;
            self.page.take();
            if let Some(pool) = &self.pool {
                pool.abandon_checkout(self.live_name.clone(), self.target_id.clone());
            }
        }
        if let Some(child) = self.child.as_mut() {
            let _ = child.start_kill();
        }
    }
}

async fn connect_one_shot_page(ready: &cdp::BrowserReady) -> Result<(String, Option<cdp::CdpClient>)> {
    if let Some(browser_ws) = ready.browser_ws.as_deref() {
        if let Ok(mut browser) = cdp::CdpClient::connect(browser_ws).await {
            let target_id = match browser.page_targets().await {
                Ok(ids) if !ids.is_empty() => Some(ids[0].clone()),
                _ => browser.create_page_target().await.ok(),
            };
            if let Some(id) = target_id {
                let page_ws = cdp::page_websocket_url(ready.port, &id);
                if browser.attach_page_target(&id).await.unwrap_or(false) {
                    return Ok((page_ws, Some(browser)));
                }
                return Ok((page_ws, None));
            }
        }
    }
    let page_ws = cdp::discover_page_ws(ready.port).await?;
    Ok((page_ws, None))
}

pub(crate) async fn wait_for_browser_ready(
    child: &mut Child,
    user_data_dir: &Path,
    timeout_ms: u64,
) -> Result<cdp::BrowserReady> {
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(drain_pipe(stdout));
    }
    let mut stderr = child.stderr.take();
    let path = user_data_dir.join("DevToolsActivePort");
    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    let mut stderr_acc = String::new();
    let mut buf = [0u8; 1024];
    loop {
        if let Some(ready) = cdp::parse_devtools_listening(&stderr_acc) {
            spawn_stderr_drain(stderr);
            return Ok(ready);
        }
        if path.exists() {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if let Some(ready) = cdp::parse_devtools_active_port(&text) {
                spawn_stderr_drain(stderr);
                return Ok(ready);
            }
        }
        if Instant::now() >= deadline {
            spawn_stderr_drain(stderr);
            return Err(OsMiniError::Timeout(timeout_ms));
        }
        if let Ok(Some(status)) = child.try_wait() {
            if let Some(mut pipe) = stderr.take() {
                let mut rest = Vec::new();
                let _ = tokio::time::timeout(
                    Duration::from_millis(50),
                    pipe.read_to_end(&mut rest),
                )
                .await;
                stderr_acc.push_str(&String::from_utf8_lossy(&rest));
            }
            if let Some(ready) = cdp::parse_devtools_listening(&stderr_acc) {
                return Ok(ready);
            }
            let tail = stderr_acc.trim();
            let detail = if tail.len() > 400 {
                &tail[tail.len() - 400..]
            } else {
                tail
            };
            return Err(OsMiniError::Other(format!(
                "browser exited before DevTools became ready ({status}): {detail}"
            )));
        }
        if let Some(pipe) = stderr.as_mut() {
            tokio::select! {
                read = pipe.read(&mut buf) => {
                    match read {
                        Ok(0) => stderr = None,
                        Ok(n) => stderr_acc.push_str(&String::from_utf8_lossy(&buf[..n])),
                        Err(_) => stderr = None,
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(cdp::DEBUG_PORT_POLL_MS)) => {}
            }
        } else {
            tokio::time::sleep(Duration::from_millis(cdp::DEBUG_PORT_POLL_MS)).await;
        }
    }
}

async fn drain_pipe<R: AsyncReadExt + Unpin>(mut reader: R) {
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

fn spawn_stderr_drain(stderr: Option<tokio::process::ChildStderr>) {
    if let Some(stderr) = stderr {
        tokio::spawn(drain_pipe(stderr));
    }
}

pub(crate) fn discover_browser(cfg: &AdapterFileConfig) -> Option<PathBuf> {
    discover_browser_with(
        discover::browser_env_override().as_deref(),
        cfg,
        discover::bundled_osminibrowser(),
        || discover_system_browser(cfg),
    )
}

fn discover_browser_with(
    env_override: Option<&Path>,
    cfg: &AdapterFileConfig,
    bundled: Option<PathBuf>,
    fallback: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    env_override
        .into_iter()
        .chain(cfg.overrides.get("browser").map(Path::new))
        .find(|path| discover::is_executable(path))
        .map(Path::to_path_buf)
        .or(bundled)
        .or_else(fallback)
}

fn discover_system_browser(cfg: &AdapterFileConfig) -> Option<PathBuf> {
    let extra: Vec<PathBuf> = cfg.extra_paths.iter().map(PathBuf::from).collect();
    find_binary(
        browser_binary_names(),
        None,
        &extra,
        &browser_standard_locations(),
    )
    .filter(|path| crate::tool_detect::adapter_can_run("browser", path))
    .or_else(|| crate::tool_detect::detected_path("chrome"))
}

fn discover_headless_shell(cfg: &AdapterFileConfig) -> Option<PathBuf> {
    let extra: Vec<PathBuf> = cfg.extra_paths.iter().map(PathBuf::from).collect();
    find_binary(
        headless_shell_binary_names(),
        None,
        &extra,
        &headless_shell_standard_locations(),
    )
}

fn discover_browser_for_launch(
    cfg: &AdapterFileConfig,
    launch: &browser::BrowserLaunchOpts,
) -> Option<PathBuf> {
    discover_browser_for_launch_with(
        discover::browser_env_override().as_deref(),
        cfg,
        discover::bundled_osminibrowser(),
        launch,
        || discover_headless_shell(cfg),
        || discover_system_browser(cfg),
    )
}

fn discover_browser_for_launch_with(
    env_override: Option<&Path>,
    cfg: &AdapterFileConfig,
    bundled: Option<PathBuf>,
    launch: &browser::BrowserLaunchOpts,
    headless: impl FnOnce() -> Option<PathBuf>,
    system: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    discover_browser_with(env_override, cfg, bundled, || {
        if launch.ai_fast && !launch.gpu {
            headless().or_else(system)
        } else {
            system()
        }
    })
}

fn browser_profile_mode(launch: &browser::BrowserLaunchOpts) -> &'static str {
    profile::profile_mode_key(launch)
}

fn browser_phase_timings(
    profile_mode: &str,
    browser_launch_ms: u64,
    cdp_connect_ms: u64,
    steps: &[cdp::StepResult],
    total_ms: u64,
) -> Value {
    let sum = |action: &str| -> u64 {
        steps
            .iter()
            .filter(|step| step.action == action)
            .map(|step| step.duration_ms.unwrap_or(0))
            .sum()
    };
    json!({
        "profile_mode": profile_mode,
        "browser_launch_ms": browser_launch_ms,
        "cdp_connect_ms": cdp_connect_ms,
        "navigate_ms": sum("navigate"),
        "wait_ms": sum("wait_ms") + sum("wait") + sum("wait_stable"),
        "screenshot_ms": sum("screenshot"),
        "total_ms": total_ms,
    })
}

fn attach_timings(tool: &str, stdout: String, timings: &Value, requested: bool) -> Result<String> {
    if !requested {
        return Ok(stdout);
    }
    if tool == "headless_browser_dump_dom" {
        return Ok(serde_json::to_string_pretty(&json!({
            "dom": stdout,
            "timings": timings,
        }))?);
    }
    if stdout.trim().is_empty() {
        return Ok(serde_json::to_string_pretty(
            &json!({ "timings": timings }),
        )?);
    }
    if let Ok(mut value) = serde_json::from_str::<Value>(&stdout) {
        if let Some(obj) = value.as_object_mut() {
            obj.insert("timings".into(), timings.clone());
            return Ok(serde_json::to_string_pretty(&value)?);
        }
    }
    Ok(stdout)
}

pub(crate) fn discover_blender_for_home(home: &Path) -> Option<PathBuf> {
    discover_blender(&load_adapter_config(home))
}

fn discover_blender(cfg: &AdapterFileConfig) -> Option<PathBuf> {
    if std::env::var("OSMINIAI_NO_BLENDER").as_deref() == Ok("1") {
        return None;
    }
    let override_path = cfg.overrides.get("blender").map(PathBuf::from);
    let extra: Vec<PathBuf> = cfg.extra_paths.iter().map(PathBuf::from).collect();
    let found = find_binary(
        blender_binary_names(),
        override_path.as_deref(),
        &extra,
        &blender_standard_locations(),
    );
    if let Some(path) = found {
        if crate::tool_detect::adapter_can_run("blender", &path) {
            return Some(path);
        }
    }
    crate::tool_detect::detected_path("blender")
}


/// A catalog tool that is installed on this computer but has no portable copy
/// registered yet. Uses the catalog's allowed flags, so recipes can call it.
fn detected_catalog_adapter(name: &str) -> Option<discover::CustomAdapterConfig> {
    let entry = crate::tools::builtin_catalog().into_iter().find(|e| e.name == name)?;
    if matches!(entry.adapter.as_deref(), Some("blender") | Some("browser")) {
        return None;
    }
    let path = crate::tool_detect::detected_path(name)?;
    Some(discover::CustomAdapterConfig {
        name: name.to_string(),
        binary: path.display().to_string(),
        candidates: vec![name.to_string()],
        allowed_flags: entry.allowed_flags,
        timeout_ms: Some(30_000),
    })
}

fn discover_custom(cfg: &AdapterFileConfig, custom: &CustomAdapterConfig) -> Option<PathBuf> {
    if let Some(over) = cfg.overrides.get(&custom.name) {
        let path = PathBuf::from(over);
        if discover::is_executable(&path) && crate::tool_detect::adapter_can_run(&custom.name, &path) {
            return Some(path);
        }
    }
    let mut names = vec![custom.binary.as_str()];
    for c in &custom.candidates {
        names.push(c.as_str());
    }
    let extra: Vec<PathBuf> = cfg.extra_paths.iter().map(PathBuf::from).collect();
    let override_path = PathBuf::from(&custom.binary);
    let override_ref = if override_path.is_absolute() {
        Some(override_path.as_path())
    } else {
        None
    };
    if let Some(found) = find_binary(&names, override_ref, &extra, &[]) {
        if crate::tool_detect::adapter_can_run(&custom.name, &found) {
            return Some(found);
        }
    }
    // No portable copy: use a working copy already installed on this computer.
    crate::tool_detect::detected_path(&custom.name)
}

fn resolve_browser_target(
    vfs: &Vfs,
    mounts: &MountTable,
    stage: &StageDir,
    args: &Value,
) -> Result<String> {
    if let Some(url) = arg_str(args, "url") {
        if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("file:") {
            return Ok(url);
        }
        return Err(OsMiniError::Invalid(
            "url must be http(s) or file://".into(),
        ));
    }
    if let Some(path) = arg_str(args, "html_path") {
        let staged = resolve_input_file(vfs, mounts, stage, &path)?;
        return Ok(browser::file_url(&staged));
    }
    Err(OsMiniError::Invalid(
        "browser tools require url or html_path".into(),
    ))
}

fn resolve_input_file(
    vfs: &Vfs,
    mounts: &MountTable,
    stage: &StageDir,
    path: &str,
) -> Result<PathBuf> {
    if let Some(host) = mounts.host_path_for(path)? {
        return Ok(host);
    }
    stage.stage_file(vfs, path)
}

/// Read each override file: a session VFS path, or `mounts/<alias>/...` for a
/// mounted host file. Files are re-read every call so edits show up in live tabs.
fn load_url_overrides(
    vfs: &Vfs,
    mounts: &MountTable,
    rules: &[cdp::UrlOverride],
) -> Result<Vec<cdp::LoadedOverride>> {
    rules
        .iter()
        .map(|rule| {
            if let Some(body) = &rule.body {
                return cdp::LoadedOverride::new(rule, body.as_bytes());
            }
            let bytes = if Path::new(&rule.path).is_absolute() || rule.path.starts_with("./") {
                let host = host_output::HostRoots::for_session(vfs, mounts).resolve(&rule.path)?;
                if host.metadata()?.len() > cdp::route::MAX_OVERRIDE_BYTES as u64 {
                    return Err(OsMiniError::Limit("route file too large".into()));
                }
                std::fs::read(host)?
            } else if MountTable::is_mount_path(&rule.path) {
                let host = mounts.resolve_existing(&rule.path)?;
                let len = std::fs::metadata(&host)?.len();
                if len > cdp::route::MAX_OVERRIDE_BYTES as u64 {
                    return Err(OsMiniError::Limit(format!(
                        "override file {} exceeds {} bytes",
                        rule.path,
                        cdp::route::MAX_OVERRIDE_BYTES
                    )));
                }
                std::fs::read(host)?
            } else {
                vfs.read(&rule.path)?
            };
            cdp::LoadedOverride::new(rule, &bytes)
        })
        .collect()
}

fn link_mounts_into_stage(stage: &StageDir, mounts: &MountTable) -> Result<()> {
    for mount in mounts.list() {
        let dest = stage.path.join("mounts").join(&mount.alias);
        crate::mounts::link_dir(Path::new(&mount.host_path), &dest)?;
    }
    Ok(())
}

fn maybe_snapshot(vfs: &Vfs, snapshot: bool) -> Result<Option<String>> {
    if snapshot {
        Ok(Some(vfs.snapshot_create(Some("adapter-run"))?.id))
    } else {
        Ok(None)
    }
}

fn find_prefixed_outputs(dir: &Path, output: &str) -> Vec<PathBuf> {
    let stem = Path::new(output)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(output);
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(stem) && entry.path().is_file() {
            found.push(entry.path());
        }
    }
    found.sort();
    found
}

pub(crate) struct ExecOut {
    pub(crate) status: i32,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

async fn spawn_headless(
    program: &Path,
    args: &[String],
    cwd: &Path,
    timeout_ms: u64,
    stdout_limit: usize,
    stderr_limit: usize,
) -> Result<ExecOut> {
    let exec = spawn_adapter(program, args, cwd, timeout_ms, stdout_limit, stderr_limit).await?;
    if exec.status != 0 {
        return Err(OsMiniError::Other(format!(
            "adapter exited with status {}: {}", exec.status, exec.stderr
        )));
    }
    Ok(exec)
}

pub(crate) fn spawn_browser_daemon(
    program: &Path,
    args: &[String],
    cwd: &Path,
    vk_icd_manifest: Option<&Path>,
) -> Result<Child> {
    let mut cmd = Command::new(dunce::simplified(program));
    cmd.args(args)
        .current_dir(dunce::simplified(cwd))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .kill_on_drop(true);
    if let Some(manifest) = vk_icd_manifest.map(dunce::simplified) {
        // Browser children run with env_clear(), so the VROOOM Vulkan ICD must
        // be passed explicitly — and it must never leak into SwiftShader runs.
        cmd.env("VK_ICD_FILENAMES", manifest);
        cmd.env("VK_DRIVER_FILES", manifest);
    }
    apply_adapter_env(&mut cmd, cwd);
    apply_browser_host_cache_env(&mut cmd);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // no console window
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    cmd.spawn()
        .map_err(|e| OsMiniError::Other(format!("failed to spawn '{}': {e}", program.display())))
}

pub(crate) async fn spawn_adapter(
    program: &Path,
    args: &[String],
    cwd: &Path,
    timeout_ms: u64,
    stdout_limit: usize,
    stderr_limit: usize,
) -> Result<ExecOut> {
    if crate::tool_detect::is_silent_blender_launcher(program) {
        // The Store launcher discards Blender's console output. Redirect it to
        // temporary files inside Blender and return those contents.
        let logs = tempfile::Builder::new().prefix("osminiai-blender-").tempdir()?;
        let out_path = logs.path().join("stdout.txt");
        let err_path = logs.path().join("stderr.txt");
        let adapted = blender::silent_launcher_args(args, &out_path, &err_path)?;
        let mut exec = spawn_adapter_inner(program, &adapted, cwd, timeout_ms, stdout_limit, stderr_limit).await?;
        let read = |p: &Path, limit: usize| -> String {
            use std::io::Read;
            let mut data = Vec::new();
            if let Ok(f) = std::fs::File::open(p) {
                let _ = f.take(limit as u64).read_to_end(&mut data);
            }
            String::from_utf8_lossy(&data).into_owned()
        };
        let out = read(&out_path, stdout_limit);
        let err = read(&err_path, stderr_limit);
        if !out.is_empty() {
            exec.stdout.push_str(&out);
        }
        if !err.is_empty() {
            exec.stderr.push_str(&err);
        }
        if !out_path.exists() && exec.status == 0 {
            return Err(OsMiniError::Other(
                "The Microsoft Store version of Blender closed without running the background job. Install a portable copy of blender in Tools.".into(),
            ));
        }
        return Ok(exec);
    }
    spawn_adapter_inner(program, args, cwd, timeout_ms, stdout_limit, stderr_limit).await
}

async fn spawn_adapter_inner(
    program: &Path,
    args: &[String],
    cwd: &Path,
    timeout_ms: u64,
    stdout_limit: usize,
    stderr_limit: usize,
) -> Result<ExecOut> {
    let mut cmd = Command::new(dunce::simplified(program));
    cmd.args(args)
        .current_dir(dunce::simplified(cwd))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .kill_on_drop(true);
    apply_adapter_env(&mut cmd, cwd);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // no console window
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| OsMiniError::Other(format!("failed to spawn '{}': {e}", program.display())))?;
    let mut stdout = child.stdout.take().expect("stdout");
    let mut stderr = child.stderr.take().expect("stderr");
    let stdout_buf = Arc::new(Mutex::new(Vec::new()));
    let stderr_buf = Arc::new(Mutex::new(Vec::new()));
    let stdout_sink = stdout_buf.clone();
    let stderr_sink = stderr_buf.clone();
    let stdout_task =
        tokio::spawn(
            async move { read_capped_shared(&mut stdout, stdout_limit, stdout_sink).await },
        );
    let stderr_task =
        tokio::spawn(
            async move { read_capped_shared(&mut stderr, stderr_limit, stderr_sink).await },
        );

    let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
    let mut wait = Box::pin(child.wait());
    let outcome = tokio::select! {
        status = &mut wait => WaitOutcome::Exited(status),
        _ = tokio::time::sleep_until(deadline) => WaitOutcome::TimedOut,
    };

    match outcome {
        WaitOutcome::Exited(Ok(status)) => {
            let _ = stdout_task.await;
            let _ = stderr_task.await;
            let stdout = stdout_buf.lock().clone();
            let stderr = stderr_buf.lock().clone();
            let code = status.code().unwrap_or(1);
            Ok(ExecOut {
                status: code,
                stdout: String::from_utf8_lossy(&stdout).into_owned(),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
            })
        }
        WaitOutcome::Exited(Err(e)) => Err(e.into()),
        WaitOutcome::TimedOut => {
            drop(wait);
            kill_process_tree(&mut child).await;
            let _ = child.wait().await;
            let _ = stdout_task.await;
            let _ = stderr_task.await;
            let stderr = stderr_buf.lock();
            if stderr.is_empty() {
                return Err(OsMiniError::Timeout(timeout_ms));
            }
            Err(OsMiniError::Other(format!(
                "{}: {}",
                OsMiniError::Timeout(timeout_ms),
                String::from_utf8_lossy(&stderr)
            )))
        }
    }
}

enum WaitOutcome {
    Exited(std::io::Result<std::process::ExitStatus>),
    TimedOut,
}

pub(crate) async fn kill_process_tree(child: &mut Child) {
    if let Some(pid) = child.id() {
        kill_pid_tree(pid);
    }
    let _ = child.start_kill();
}

fn kill_pid_tree(pid: u32) {
    #[cfg(unix)]
    {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
            libc::kill(pid as i32, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        windows_kill_process_tree(pid);
    }
}

#[cfg(windows)]
fn windows_kill_process_tree(pid: u32) {
    use std::collections::{HashMap, HashSet, VecDeque};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32First, Process32Next, PROCESSENTRY32, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    unsafe {
        // Take a single system process snapshot and walk all descendants via BFS
        // instead of taking a new full-system snapshot per child process.
        let mut by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot != INVALID_HANDLE_VALUE {
            let mut entry: PROCESSENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32>() as u32;
            if Process32First(snapshot, &mut entry) != 0 {
                loop {
                    if entry.th32ProcessID != entry.th32ParentProcessID {
                        by_parent
                            .entry(entry.th32ParentProcessID)
                            .or_default()
                            .push(entry.th32ProcessID);
                    }
                    if Process32Next(snapshot, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snapshot);
        }
        let mut order = Vec::new();
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        seen.insert(pid);
        queue.push_back(pid);
        while let Some(curr) = queue.pop_front() {
            order.push(curr);
            if let Some(children) = by_parent.get(&curr) {
                for &child in children {
                    if seen.insert(child) {
                        queue.push_back(child);
                    }
                }
            }
        }
        // Terminate children before parent.
        for target_pid in order.into_iter().rev() {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, target_pid);
            if !handle.is_null() {
                TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }
}

async fn read_capped_shared<R: AsyncReadExt + Unpin>(
    reader: &mut R,
    limit: usize,
    sink: Arc<Mutex<Vec<u8>>>,
) {
    let mut tmp = [0u8; 8192];
    loop {
        match reader.read(&mut tmp).await {
            Ok(0) => break,
            Ok(n) => {
                let mut buf = sink.lock();
                if buf.len() < limit {
                    let take = (limit - buf.len()).min(n);
                    buf.extend_from_slice(&tmp[..take]);
                }
            }
            Err(_) => break,
        }
    }
}

fn apply_adapter_env(cmd: &mut Command, cwd: &Path) {
    let cwd = dunce::simplified(cwd);
    cmd.env("HOME", cwd);
    cmd.env("TMP", cwd);
    cmd.env("TEMP", cwd);
    cmd.env("TMPDIR", cwd);
    cmd.env("LANG", "C");
    cmd.env("OSMINIAI_ADAPTER_CWD", cwd);
    if let Ok(path) = std::env::var("PATH") {
        cmd.env("PATH", path);
    }
    // Keep host GUI/session sockets out of headless adapter processes.
    apply_windows_browser_host_env(cmd);
}

#[cfg(any(windows, test))]
pub(crate) const WINDOWS_BROWSER_HOST_ENV_KEYS: &[&str] = &[
    "LOCALAPPDATA",
    "APPDATA",
    "SystemRoot",
    "WINDIR",
    "SYSTEMDRIVE",
    "PROGRAMDATA",
    "ALLUSERSPROFILE",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "CommonProgramFiles",
    "COMSPEC",
    "PATHEXT",
    "USERPROFILE",
    "USERNAME",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
];

#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct WindowsBrowserHostEnv {
    pub vars: Vec<(String, String)>,
}

#[cfg(any(windows, test))]
pub(crate) fn resolve_windows_browser_host_env(
    lookup: impl Fn(&str) -> Option<String>,
) -> WindowsBrowserHostEnv {
    let mut vars = Vec::new();
    for key in WINDOWS_BROWSER_HOST_ENV_KEYS {
        let value = lookup(key).or_else(|| match *key {
            "WINDIR" => lookup("windir"),
            "SYSTEMDRIVE" => lookup("SystemDrive"),
            "COMSPEC" => lookup("ComSpec"),
            "ProgramFiles" => lookup("PROGRAMFILES"),
            "CommonProgramFiles" => lookup("COMMONPROGRAMFILES"),
            _ => None,
        });
        if let Some(raw) = value {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                vars.push(((*key).to_string(), trimmed.to_string()));
            }
        }
    }
    WindowsBrowserHostEnv { vars }
}

fn apply_windows_browser_host_env(cmd: &mut Command) {
    #[cfg(windows)]
    {
        let resolved = resolve_windows_browser_host_env(|key| std::env::var(key).ok());
        for (key, value) in resolved.vars {
            cmd.env(key, value);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

#[cfg(any(unix, test))]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct BrowserHostCacheEnv {
    pub xdg_cache_home: Option<PathBuf>,
    pub fontconfig_path: Option<String>,
    pub fontconfig_file: Option<String>,
    pub fontconfig_cache: Option<String>,
}

#[cfg(any(unix, test))]
pub(crate) fn resolve_browser_host_cache_env(
    xdg_cache_home: Option<&str>,
    real_home: Option<&str>,
    fontconfig_path: Option<&str>,
    fontconfig_file: Option<&str>,
    fontconfig_cache: Option<&str>,
    cache_exists: impl Fn(&Path) -> bool,
) -> BrowserHostCacheEnv {
    let nonempty = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    };
    let xdg_cache_home = nonempty(xdg_cache_home).map(PathBuf::from).or_else(|| {
        let home = nonempty(real_home)?;
        let cache = PathBuf::from(home).join(".cache");
        cache_exists(&cache).then_some(cache)
    });
    BrowserHostCacheEnv {
        xdg_cache_home,
        fontconfig_path: nonempty(fontconfig_path),
        fontconfig_file: nonempty(fontconfig_file),
        fontconfig_cache: nonempty(fontconfig_cache),
    }
}

fn apply_browser_host_cache_env(cmd: &mut Command) {
    #[cfg(unix)]
    {
        let resolved = resolve_browser_host_cache_env(
            std::env::var("XDG_CACHE_HOME").ok().as_deref(),
            std::env::var("HOME").ok().as_deref(),
            std::env::var("FONTCONFIG_PATH").ok().as_deref(),
            std::env::var("FONTCONFIG_FILE").ok().as_deref(),
            std::env::var("FONTCONFIG_CACHE").ok().as_deref(),
            |path| path.exists(),
        );
        if let Some(cache) = resolved.xdg_cache_home {
            cmd.env("XDG_CACHE_HOME", cache);
        }
        if let Some(path) = resolved.fontconfig_path {
            cmd.env("FONTCONFIG_PATH", path);
        }
        if let Some(file) = resolved.fontconfig_file {
            cmd.env("FONTCONFIG_FILE", file);
        }
        if let Some(cache) = resolved.fontconfig_cache {
            cmd.env("FONTCONFIG_CACHE", cache);
        }
    }
    #[cfg(windows)]
    {
        // apply_adapter_env already applied Windows host environment keys.
        let _ = cmd;
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = cmd;
    }
}

fn screenshot_extras(vfs: &Vfs, args: &Value, bytes: &[u8]) -> Result<String> {
    let mut payload = json!({});
    if args.get("check_blank").and_then(|v| v.as_bool()) == Some(true) {
        payload["blank"] = serde_json::to_value(visual::blank_frame_check(bytes)?)?;
    }
    if let Some(previous) = arg_str(args, "diff_against") {
        if let Ok(before) = vfs.read(&previous) {
            let overlay = args
                .get("overlay")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let mut diff = visual::visual_diff(&before, bytes, overlay)?;
            if overlay {
                if let Some(png) = diff.overlay_png.take() {
                    let overlay_path = arg_str(args, "overlay_output")
                        .unwrap_or_else(|| "diff-overlay.png".into());
                    vfs.write(&overlay_path, &png)?;
                    payload["overlay"] = json!(overlay_path);
                }
            }
            payload["diff"] = serde_json::to_value(&diff)?;
        }
    }
    if payload.as_object().map(|o| o.is_empty()).unwrap_or(true) {
        Ok(String::new())
    } else {
        Ok(serde_json::to_string_pretty(&payload)?)
    }
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(|v| v.as_u64())
}

fn string_array(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

pub fn adapter_tool_schemas() -> Vec<Value> {
    let session = json!({"type":"string"});
    let mut schemas = vec![
        json!({
            "name": "adapters_list",
            "description": "Discover installed headless host tools (browser, Blender, custom CLIs)",
            "inputSchema": {"type":"object","properties":{}}
        }),
        json!({
            "name": "headless_browser_dump_dom",
            "description": "Render a URL or VFS HTML file in headless Chromium and return the DOM",
            "inputSchema": {"type":"object","properties":{
                "session": session, "url":{"type":"string"}, "html_path":{"type":"string"},
                "output":{"type":"string"}, "snapshot":{"type":"boolean"}, "timeout_ms":{"type":"integer"},
                "gpu":{"type":"boolean"}, "wait_ms":{"type":"integer"},
                "wait_until":{"type":"string"}, "init_script":{"type":"string"},
                "close_browser":{"type":"boolean"},
                "ai_fast":{"type":"boolean"}, "fresh_profile":{"type":"boolean"},
                "swiftshader":{"type":"boolean"}, "cpu_renderer":{"type":"string","enum":["swiftshader","vrooom","auto"]},
                "block_media":{"type":"boolean"},
                "block_urls":{"type":"array"}, "wait_stable":{"type":"boolean"},
                "timings":{"type":"boolean"},
                "auto":{"type":"boolean"}, "no_auto":{"type":"boolean"},
                "tab":{"type":"string"}, "reuse_tab":{"type":"boolean"},
                "force_reload":{"type":"boolean"}, "daemon":{"type":"boolean"}
            }}
        }),
        json!({
            "name": "headless_browser_screenshot",
            "description": "Capture a PNG screenshot into the session VFS",
            "inputSchema": {"type":"object","properties":{
                "session": session, "url":{"type":"string"}, "html_path":{"type":"string"},
                "output":{"type":"string"}, "width":{"type":"integer"}, "height":{"type":"integer"},
                "device_scale_factor":{"type":"number"},
                "snapshot":{"type":"boolean"}, "gpu":{"type":"boolean"}, "wait_ms":{"type":"integer"},
                "wait_until":{"type":"string"}, "init_script":{"type":"string"},
                "timeout_ms":{"type":"integer"}, "close_browser":{"type":"boolean"},
                "check_blank":{"type":"boolean"}, "diff_against":{"type":"string"},
                "overlay":{"type":"boolean"},
                "ai_fast":{"type":"boolean"}, "fresh_profile":{"type":"boolean"},
                "swiftshader":{"type":"boolean"}, "cpu_renderer":{"type":"string","enum":["swiftshader","vrooom","auto"]},
                "block_media":{"type":"boolean"},
                "block_urls":{"type":"array"}, "wait_stable":{"type":"boolean"},
                "timings":{"type":"boolean"},
                "auto":{"type":"boolean"}, "no_auto":{"type":"boolean"},
                "tab":{"type":"string"}, "reuse_tab":{"type":"boolean"},
                "force_reload":{"type":"boolean"}, "daemon":{"type":"boolean"}
            }}
        }),
        json!({
            "name": "headless_browser_page_map",
            "description": "List visible buttons, links, and fields as a compact numbered page map",
            "inputSchema": {"type":"object","properties":{
                "session": session, "url":{"type":"string"}, "html_path":{"type":"string"},
                "output":{"type":"string"}, "width":{"type":"integer"}, "height":{"type":"integer"},
                "gpu":{"type":"boolean"}, "wait_ms":{"type":"integer"},
                "cpu_renderer":{"type":"string","enum":["swiftshader","vrooom","auto"]},
                "wait_until":{"type":"string"}, "init_script":{"type":"string"},
                "timeout_ms":{"type":"integer"}, "close_browser":{"type":"boolean"},
                "auto":{"type":"boolean"}, "no_auto":{"type":"boolean"},
                "tab":{"type":"string"}, "reuse_tab":{"type":"boolean"},
                "force_reload":{"type":"boolean"}, "daemon":{"type":"boolean"}
            }}
        }),
        json!({
            "name": "headless_browser_observe",
            "description": "Return a compact page map and a blank-frame check without sending a full screenshot unless asked",
            "inputSchema": {"type":"object","properties":{
                "session": session, "url":{"type":"string"}, "html_path":{"type":"string"},
                "output":{"type":"string"}, "save_screenshot":{"type":"boolean"},
                "check_blank":{"type":"boolean"}, "width":{"type":"integer"}, "height":{"type":"integer"},
                "gpu":{"type":"boolean"}, "wait_ms":{"type":"integer"},
                "cpu_renderer":{"type":"string","enum":["swiftshader","vrooom","auto"]},
                "wait_until":{"type":"string"}, "timeout_ms":{"type":"integer"},
                "close_browser":{"type":"boolean"}
            }}
        }),
        json!({
            "name": "headless_browser_pdf",
            "description": "Export a page to PDF in the session VFS",
            "inputSchema": {"type":"object","properties":{
                "session": session, "url":{"type":"string"}, "html_path":{"type":"string"},
                "output":{"type":"string"}, "snapshot":{"type":"boolean"},
                "gpu":{"type":"boolean"}, "wait_ms":{"type":"integer"},
                "cpu_renderer":{"type":"string","enum":["swiftshader","vrooom","auto"]},
                "wait_until":{"type":"string"}, "init_script":{"type":"string"},
                "timeout_ms":{"type":"integer"}, "close_browser":{"type":"boolean"}
            }}
        }),
        json!({
            "name": "headless_browser_interact",
            "description": "Drive headless Chrome over the DevTools Protocol with JSON steps including click, type, press (key, modifiers), hover, scroll (delta_y), upload (selector, path) and download (url, output)",
            "inputSchema": {"type":"object","properties":{
                "session": session, "url":{"type":"string"}, "steps":{"type":"array","description":"Includes wait_enabled (selector or text), click with wait_enabled, sample (expression, interval_ms, count or duration_ms), save_storage (output, optional origin), restore_storage (path or output)"}, "gpu":{"type":"boolean"},
                "console_log":{"type":"boolean"}, "network_log":{"enum":[true,false,"all"]},
                "max_ms":{"type":"integer","minimum":0}, "autoplay":{"type":"boolean"},
                "chrome_args":{"oneOf":[{"type":"string"},{"type":"array","items":{"type":"string"}}]},
                "wait_ms":{"type":"integer"}, "wait_until":{"type":"string"},
                "width":{"type":"integer"}, "height":{"type":"integer"},
                "device_scale_factor":{"type":"number"}, "init_script":{"type":"string"},
                "timeout_ms":{"type":"integer"}, "snapshot":{"type":"boolean"},
                "close_browser":{"type":"boolean"},
                "check_blank":{"type":"boolean"}, "diff_against":{"type":"string"},
                "ai_fast":{"type":"boolean"}, "fresh_profile":{"type":"boolean"},
                "swiftshader":{"type":"boolean"}, "cpu_renderer":{"type":"string","enum":["swiftshader","vrooom","auto"]},
                "block_media":{"type":"boolean"},
                "block_urls":{"type":"array"}, "wait_stable":{"type":"boolean"},
                "timings":{"type":"boolean"},
                "auto":{"type":"boolean"}, "no_auto":{"type":"boolean"},
                "tab":{"type":"string"}, "reuse_tab":{"type":"boolean"},
                "force_reload":{"type":"boolean"}, "daemon":{"type":"boolean"}
            }, "anyOf":[{"required":["steps"]},{"required":["url"]},{"required":["html_path"]}]}
        }),
        json!({
            "name": "visual_diff",
            "description": "Compare two PNG pictures, or check whether one picture looks blank",
            "inputSchema": {"type":"object","properties":{
                "session": session, "before":{"type":"string"}, "after":{"type":"string"},
                "image":{"type":"string"}, "overlay":{"type":"boolean"}, "output":{"type":"string"}
            }}
        }),
        json!({
            "name": "headless_browser_close",
            "description": "Close the warm headless Chrome process kept by serve or MCP",
            "inputSchema": {"type":"object","properties":{
                "session": session
            }}
        }),
        json!({
            "name": "headless_browser_list_tabs",
            "description": "List named live browser tabs kept open by serve, MCP, or the browser daemon",
            "inputSchema": {"type":"object","properties":{
                "session": session
            }}
        }),
        json!({
            "name": "headless_browser_close_tab",
            "description": "Close one named live browser tab",
            "inputSchema": {"type":"object","properties":{
                "session": session, "tab":{"type":"string"}
            }, "required":["tab"]}
        }),
        json!({
            "name": "headless_blender_render",
            "description": "Render a .blend scene headlessly into the VFS",
            "inputSchema": {"type":"object","properties":{
                "session": session, "scene":{"type":"string"}, "output":{"type":"string"},
                "frame":{"type":"integer"}, "frame_start":{"type":"integer"}, "frame_end":{"type":"integer"},
                "animation":{"type":"boolean"}, "engine":{"type":"string"}, "device":{"type":"string"},
                "peer":{"type":"string"}, "remote":{"type":"boolean"}, "local_cpu":{"type":"boolean"},
                "snapshot":{"type":"boolean"}, "timeout_ms":{"type":"integer"}
            }, "required":["scene"]}
        }),
        json!({
            "name": "headless_blender_python",
            "description": "Run a Python script in background Blender against VFS files",
            "inputSchema": {"type":"object","properties":{
                "session": session, "script":{"type":"string"}, "scene":{"type":"string"},
                "output":{"type":"string"}, "args":{"type":"array"}, "outputs":{"type":"array"},
                "peer":{"type":"string"}, "remote":{"type":"boolean"}, "local_cpu":{"type":"boolean"},
                "snapshot":{"type":"boolean"}, "timeout_ms":{"type":"integer"}
            }, "required":["script"]}
        }),
        json!({
            "name": "headless_custom_run",
            "description": "Run a configured custom headless CLI with VFS staging",
            "inputSchema": {"type":"object","properties":{
                "session": session, "name":{"type":"string"}, "args":{"type":"array"},
                "inputs":{"type":"array"}, "outputs":{"type":"array"},
                "stage_workspace":{"type":"boolean"}, "snapshot":{"type":"boolean"}
            },             "required":["name"]}
        }),
    ];
    add_browser_qa_schema_fields(&mut schemas);
    schemas
}

/// Shared schema text for timeout_ms, output_host and override_urls/route.
fn add_browser_qa_schema_fields(schemas: &mut [Value]) {
    let override_schema = json!({
        "description": "Serve a file (path) or inline body before navigation. Use a glob, prefix:, contains: or regex: pattern. Status defaults to 200.",
        "oneOf": [
            {"type":"array","items":{"type":"object","properties":{
                "pattern":{"type":"string"},"path":{"type":"string"},"body":{"type":"string"},"status":{"type":"integer","minimum":100,"maximum":599},"headers":{"type":"object","additionalProperties":{"type":"string"}},"content_type":{"type":"string"}},"required":["pattern"],"oneOf":[{"required":["path"]},{"required":["body"]}]}},
            {"type":"object","additionalProperties":{"type":"string"}}
        ]
    });
    let timeout = json!({"type":"integer","minimum":1,
        "description":"Whole-call timeout in ms, honored end to end (launch, navigation, waits, screenshots, CDP commands). Default 30000; raised to cover max_ms when omitted."});
    let output_host = json!({"type":"string",
        "description":"Also write the output file to this host path. Must be inside the session workspace, the current directory or a registered mount; .. and symlink escapes are rejected. output stays a session VFS path."});
    for schema in schemas.iter_mut() {
        let name = schema["name"].as_str().unwrap_or_default().to_string();
        if !name.starts_with("headless_browser_")
            || matches!(
                name.as_str(),
                "headless_browser_close" | "headless_browser_list_tabs" | "headless_browser_close_tab"
            )
        {
            continue;
        }
        let Some(props) = schema["inputSchema"]["properties"].as_object_mut() else {
            continue;
        };
        props.insert("timeout_ms".into(), timeout.clone());
        props.insert(
            "uncapped_fps".into(),
            json!({"type":"boolean","default":false,
                "description":"Disable GPU vsync and frame rate limiting for requestAnimationFrame measurements. Repeat for live tabs."}),
        );
        for key in ["routes", "intercept", "overrides"] {
            props.insert(key.into(), override_schema.clone());
        }
        if name == "headless_browser_interact" || name == "headless_browser_screenshot" {
            for key in ["screenshot_path", "out_path", "preset"] {
                props.insert(key.into(), json!({"type":"string"}));
            }
        }
        if name == "headless_browser_interact" {
            for key in [
                "html_path",
                "state_in",
                "state_out",
                "hook_js",
                "url_param",
                "state_skip_param",
            ] {
                props.insert(key.into(), json!({"type":"string"}));
            }
            props.insert(
                "track_events".into(),
                json!({"type":"array","items":{"type":"string"}}),
            );
        }
        props.insert("override_urls".into(), override_schema.clone());
        props.insert("route".into(), json!({"description": "Alias of override_urls", "oneOf": override_schema["oneOf"].clone()}));
        if matches!(
            name.as_str(),
            "headless_browser_screenshot" | "headless_browser_dump_dom" | "headless_browser_pdf"
        ) {
            props.insert("output_host".into(), output_host.clone());
        }
        if name == "headless_browser_interact" {
            props.insert("steps".into(), json!({"type":"array","description":"Includes wait_enabled (selector or text), click with wait_enabled, sample (expression, interval_ms, count or duration_ms), save_storage (output and/or output_host, optional origin), restore_storage (path or output). screenshot, dump_dom and save_storage accept output (session VFS path) and output_host (host path inside the session workspace, current directory or a registered mount); the step result reports output_host."}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::browser::{interactive_args, BrowserLaunchOpts};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn browser_override_precedence() {
        let dir = tempdir().unwrap();
        let env = std::env::current_exe().unwrap();
        let configured = dir.path().join("configured.exe");
        fs::write(&configured, b"test").unwrap();
        #[cfg(unix)]
        fs::set_permissions(&configured, fs::metadata(&env).unwrap().permissions()).unwrap();
        let mut cfg = AdapterFileConfig::default();
        cfg.overrides
            .insert("browser".into(), configured.to_str().unwrap().into());
        let empty = AdapterFileConfig::default();
        let missing = dir.path().join("missing");
        let invalid = dir.path().join("invalid");
        #[cfg(unix)]
        fs::write(&invalid, b"not executable").unwrap();
        #[cfg(not(unix))]
        fs::create_dir(&invalid).unwrap();
        let bundled = PathBuf::from("bundled");
        let system = || Some(PathBuf::from("chrome"));
        let launch = BrowserLaunchOpts {
            ai_fast: true,
            ..Default::default()
        };
        for (path, config, expected) in [
            (Some(env.as_path()), &cfg, &env),
            (None, &cfg, &configured),
            (Some(missing.as_path()), &cfg, &configured),
            (Some(invalid.as_path()), &cfg, &configured),
            (None, &empty, &bundled),
        ] {
            let bundle = Some(bundled.clone());
            let found = discover_browser_with(path, config, bundle.clone(), system);
            assert_eq!(found.as_ref(), Some(expected));
            let selected = discover_browser_for_launch_with(
                path,
                config,
                bundle,
                &launch,
                || Some("shell".into()),
                system,
            );
            assert_eq!(selected.as_ref(), Some(expected));
        }
    }

    #[test]
    fn headless_fallback_only_for_fast_cpu_launch() {
        let mut cfg = AdapterFileConfig::default();
        cfg.overrides.insert("browser".into(), String::new());
        for (ai_fast, gpu, shell, expected) in [
            (true, false, Some("shell"), "shell"),
            (true, false, None, "chrome"),
            (true, true, Some("shell"), "chrome"),
            (false, false, Some("shell"), "chrome"),
        ] {
            let launch = BrowserLaunchOpts {
                ai_fast,
                gpu,
                ..Default::default()
            };
            let selected = discover_browser_for_launch_with(
                None,
                &cfg,
                None,
                &launch,
                || shell.map(PathBuf::from),
                || Some("chrome".into()),
            );
            assert_eq!(selected.as_deref(), Some(Path::new(expected)));
        }
    }

    fn checked_out_session(pool: &Arc<BrowserPool>, name: &str, target: &str) -> CdpSession {
        CdpSession {
            page_ws: String::new(),
            cmd_args: Vec::new(),
            child: None,
            pool: Some(pool.clone()),
            port: None,
            target_id: Some(target.into()),
            extra_tab: true,
            page: None,
            tab_checked_out: true,
            profile_lease: None,
            profile_mode: "warm-test".into(),
            browser_launch_ms: 0,
            live: true,
            live_name: Some(name.into()),
            reused_live: false,
            current_url: String::new(),
            deferred_telemetry: None,
        }
    }

    #[tokio::test]
    async fn cancelled_or_failed_session_never_leaves_named_tab_busy() {
        // Cancellation: the interact future is dropped before close() runs.
        let pool = Arc::new(BrowserPool::new());
        pool.test_checkout_busy_live_tab("scene", "t1").await;
        assert_eq!(pool.test_live_tab_busy("scene").await, (Some(true), 1));
        drop(checked_out_session(&pool, "scene", "t1"));
        assert_eq!(pool.test_live_tab_busy("scene").await, (None, 0));

        // Same through a real cancelled future (as tokio::time::timeout does).
        pool.test_checkout_busy_live_tab("scene", "t2").await;
        let session = checked_out_session(&pool, "scene", "t2");
        let pending = async move {
            let _session = session;
            std::future::pending::<()>().await;
        };
        assert!(tokio::time::timeout(Duration::from_millis(5), pending)
            .await
            .is_err());
        assert_eq!(pool.test_live_tab_busy("scene").await, (None, 0));

        // Timeout / desynced client: discard frees the name immediately.
        pool.test_checkout_busy_live_tab("scene", "t3").await;
        checked_out_session(&pool, "scene", "t3").discard().await;
        assert_eq!(pool.test_live_tab_busy("scene").await, (None, 0));

        // Other errors: close() releases the tab as idle (not busy).
        pool.test_checkout_busy_live_tab("scene", "t4").await;
        checked_out_session(&pool, "scene", "t4").close().await;
        assert_eq!(pool.test_live_tab_busy("scene").await, (Some(false), 0));
    }

    #[test]
    fn browser_qa_schemas_expose_timeout_output_host_and_overrides() {
        let schemas = adapter_tool_schemas();
        let props = |name: &str| {
            schemas
                .iter()
                .find(|s| s["name"] == name)
                .unwrap()["inputSchema"]["properties"]
                .clone()
        };
        for tool in ["headless_browser_interact", "headless_browser_screenshot", "headless_browser_dump_dom"] {
            let p = props(tool);
            assert!(p["timeout_ms"].is_object(), "{tool}");
            assert!(p["override_urls"].is_object() && p["route"].is_object(), "{tool}");
        }
        assert!(props("headless_browser_screenshot")["output_host"].is_object());
        assert!(props("headless_browser_dump_dom")["output_host"].is_object());
        assert_eq!(props("headless_browser_interact")["uncapped_fps"]["default"], false);
        assert!(props("headless_browser_interact")["output_host"].is_null());
        assert!(props("headless_browser_interact")["steps"]["description"]
            .as_str()
            .unwrap()
            .contains("output_host"));
    }

    #[test]
    fn url_override_files_load_from_vfs_with_content_type() {
        let dir = tempdir().unwrap();
        let vfs = Vfs::open(dir.path()).unwrap();
        vfs.write("local/app.js", b"console.log(1)").unwrap();
        let rules = cdp::parse_overrides(&json!({"route": {"*://example.com/app.js": "local/app.js"}}))
            .unwrap();
        let loaded = load_url_overrides(&vfs, &MountTable::new(), &rules).unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].content_type.starts_with("text/javascript"));
        let missing = cdp::parse_overrides(&json!({"override_urls": [{"pattern":"*","path":"nope.js"}]}))
            .unwrap();
        assert!(load_url_overrides(&vfs, &MountTable::new(), &missing).is_err());
    }

    #[test]
    fn browser_tool_schemas_expose_cpu_renderer() {
        let schemas = adapter_tool_schemas();
        let browser_tools = [
            "headless_browser_dump_dom",
            "headless_browser_screenshot",
            "headless_browser_page_map",
            "headless_browser_observe",
            "headless_browser_pdf",
            "headless_browser_interact",
        ];
        for tool in browser_tools {
            let schema = schemas
                .iter()
                .find(|s| s.get("name").and_then(Value::as_str) == Some(tool))
                .unwrap_or_else(|| panic!("missing schema for {tool}"));
            let cpu_renderer = schema
                .get("inputSchema")
                .and_then(|s| s.get("properties"))
                .and_then(|p| p.get("cpu_renderer"));
            let cpu_renderer = cpu_renderer.unwrap_or_else(|| {
                panic!("schema for {tool} must list cpu_renderer");
            });
            assert_eq!(
                cpu_renderer.get("type").and_then(Value::as_str),
                Some("string")
            );
            let variants = cpu_renderer.get("enum").unwrap().as_array().unwrap();
            assert_eq!(
                variants,
                &vec![
                    Value::String("swiftshader".into()),
                    Value::String("vrooom".into()),
                    Value::String("auto".into()),
                ]
            );
        }
    }

    #[test]
    fn preserves_xdg_cache_home_without_moving_user_data_dir() {
        let resolved = resolve_browser_host_cache_env(
            Some("/var/cache/osminiai-host"),
            Some("/home/real-user"),
            Some("/etc/fonts"),
            Some("/etc/fonts/fonts.conf"),
            Some("/var/cache/fontconfig"),
            |_| false,
        );
        assert_eq!(
            resolved.xdg_cache_home.as_deref(),
            Some(Path::new("/var/cache/osminiai-host"))
        );
        assert_eq!(resolved.fontconfig_path.as_deref(), Some("/etc/fonts"));
        assert_eq!(
            resolved.fontconfig_file.as_deref(),
            Some("/etc/fonts/fonts.conf")
        );
        assert_eq!(
            resolved.fontconfig_cache.as_deref(),
            Some("/var/cache/fontconfig")
        );

        let isolated = Path::new("/tmp/omi-isolated-profile");
        let args = interactive_args(isolated, BrowserLaunchOpts::default());
        let user_data = args
            .iter()
            .find(|a| a.starts_with("--user-data-dir="))
            .unwrap();
        assert_eq!(user_data, "--user-data-dir=/tmp/omi-isolated-profile");
        assert!(!user_data.contains("/var/cache/osminiai-host"));
        assert!(!isolated.starts_with("/var/cache/osminiai-host"));
    }

    #[test]
    fn defaults_xdg_cache_home_to_real_home_dot_cache_when_present() {
        let resolved = resolve_browser_host_cache_env(
            None,
            Some("/home/real-user"),
            None,
            None,
            None,
            |path| path == Path::new("/home/real-user/.cache"),
        );
        assert_eq!(
            resolved.xdg_cache_home.as_deref(),
            Some(Path::new("/home/real-user/.cache"))
        );

        let missing =
            resolve_browser_host_cache_env(None, Some("/home/real-user"), None, None, None, |_| {
                false
            });
        assert!(missing.xdg_cache_home.is_none());
    }

    #[test]
    fn temp_profile_cleanup_does_not_touch_host_xdg_cache() {
        let host_cache = tempdir().unwrap();
        let marker = host_cache.path().join("fontconfig-marker");
        fs::write(&marker, b"keep-me").unwrap();
        let stage = StageDir::create_short().unwrap();
        let profile = stage.path.join("p");
        fs::create_dir_all(&profile).unwrap();
        fs::write(profile.join("DevToolsActivePort"), b"1\n").unwrap();
        let stage_path = stage.path.clone();
        drop(stage);
        assert!(!stage_path.exists());
        assert_eq!(fs::read(&marker).unwrap(), b"keep-me");
        assert!(host_cache.path().exists());
    }

    #[test]
    fn preserves_windows_host_cache_env_without_moving_temp_profile() {
        let resolved = resolve_windows_browser_host_env(|key| match key {
            "LOCALAPPDATA" => Some(r"C:\Users\Ada\AppData\Local".into()),
            "APPDATA" => Some(r"C:\Users\Ada\AppData\Roaming".into()),
            "SystemRoot" => Some(r"C:\Windows".into()),
            "WINDIR" => Some(r"C:\Windows".into()),
            "PROGRAMDATA" => Some(r"C:\ProgramData".into()),
            "ProgramFiles" => Some(r"C:\Program Files".into()),
            "ProgramFiles(x86)" => Some(r"C:\Program Files (x86)".into()),
            "CommonProgramFiles" => Some(r"C:\Program Files\Common Files".into()),
            "COMSPEC" => Some(r"C:\Windows\System32\cmd.exe".into()),
            "PATHEXT" => Some(".COM;.EXE;.BAT".into()),
            "USERPROFILE" => Some(r"C:\Users\Ada".into()),
            _ => None,
        });
        let lookup = |name: &str| {
            resolved
                .vars
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(lookup("LOCALAPPDATA"), Some(r"C:\Users\Ada\AppData\Local"));
        assert_eq!(lookup("APPDATA"), Some(r"C:\Users\Ada\AppData\Roaming"));
        assert_eq!(lookup("SystemRoot"), Some(r"C:\Windows"));
        assert_eq!(lookup("WINDIR"), Some(r"C:\Windows"));
        assert_eq!(lookup("PROGRAMDATA"), Some(r"C:\ProgramData"));
        assert_eq!(lookup("ProgramFiles"), Some(r"C:\Program Files"));
        assert_eq!(lookup("ProgramFiles(x86)"), Some(r"C:\Program Files (x86)"));
        assert_eq!(
            lookup("CommonProgramFiles"),
            Some(r"C:\Program Files\Common Files")
        );
        assert_eq!(lookup("COMSPEC"), Some(r"C:\Windows\System32\cmd.exe"));
        assert_eq!(lookup("USERPROFILE"), Some(r"C:\Users\Ada"));

        let isolated = Path::new("/tmp/omi-isolated-profile");
        let args = interactive_args(isolated, BrowserLaunchOpts::default());
        let user_data = args
            .iter()
            .find(|a| a.starts_with("--user-data-dir="))
            .unwrap();
        assert_eq!(user_data, "--user-data-dir=/tmp/omi-isolated-profile");
        assert!(!user_data.contains("AppData"));
        assert!(!isolated.starts_with(r"C:\Users\Ada"));
    }

    #[test]
    fn windows_host_env_accepts_common_aliases_and_skips_blank_values() {
        let resolved = resolve_windows_browser_host_env(|key| match key {
            "windir" => Some(r"C:\Windows".into()),
            "ComSpec" => Some(r"C:\Windows\System32\cmd.exe".into()),
            "PROGRAMFILES" => Some(r"C:\Program Files".into()),
            "LOCALAPPDATA" => Some("   ".into()),
            "APPDATA" => None,
            _ => None,
        });
        let lookup = |name: &str| {
            resolved
                .vars
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(lookup("WINDIR"), Some(r"C:\Windows"));
        assert_eq!(lookup("COMSPEC"), Some(r"C:\Windows\System32\cmd.exe"));
        assert_eq!(lookup("ProgramFiles"), Some(r"C:\Program Files"));
        assert!(lookup("LOCALAPPDATA").is_none());
        assert!(lookup("APPDATA").is_none());
    }

    #[test]
    fn temp_profile_cleanup_does_not_touch_host_windows_localappdata() {
        let host_cache = tempdir().unwrap();
        let marker = host_cache.path().join("shader-cache-marker");
        fs::write(&marker, b"keep-windows-cache").unwrap();
        let stage = StageDir::create_short().unwrap();
        let profile = stage.path.join("p");
        fs::create_dir_all(&profile).unwrap();
        fs::write(profile.join("DevToolsActivePort"), b"1\n").unwrap();
        let stage_path = stage.path.clone();
        drop(stage);
        assert!(!stage_path.exists());
        assert_eq!(fs::read(&marker).unwrap(), b"keep-windows-cache");
        assert!(host_cache.path().exists());
        assert!(!host_cache.path().starts_with(&stage_path));
    }
}
