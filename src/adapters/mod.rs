pub mod blender;
pub mod browser;
pub mod cdp;
pub mod custom;
pub mod discover;
pub mod stage;

use crate::error::{OsMiniError, Result};
use crate::mounts::MountTable;
use crate::vfs::Vfs;
use discover::{
    blender_binary_names, blender_standard_locations, browser_binary_names,
    browser_standard_locations, find_binary, load_adapter_config, AdapterFileConfig, AdapterPolicy,
    CustomAdapterConfig,
};
use parking_lot::Mutex;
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
}

impl AdapterRegistry {
    pub fn new(home: PathBuf, policy: AdapterPolicy) -> Self {
        let file_config = load_adapter_config(&home);
        Self {
            home,
            file_config,
            policy,
        }
    }

    pub fn with_config(
        home: PathBuf,
        file_config: AdapterFileConfig,
        policy: AdapterPolicy,
    ) -> Self {
        Self {
            home,
            file_config,
            policy,
        }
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
            | "headless_browser_pdf" => self.run_browser(vfs, tool, args, snapshot, mounts).await,
            "headless_browser_interact" => {
                self.run_browser_interact(vfs, args, snapshot, mounts).await
            }
            "headless_blender_render" | "headless_blender_python" => {
                self.run_blender(vfs, tool, args, snapshot, mounts).await
            }
            "headless_custom_run" => self.run_custom(vfs, args, snapshot, mounts).await,
            other => Err(OsMiniError::NotFound(format!("adapter tool {other}"))),
        }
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
        let binary = discover_browser(&self.file_config).ok_or_else(|| {
            OsMiniError::NotFound("no Chromium/Chrome/Edge binary discovered".into())
        })?;
        // Chromium's process-singleton socket lives under cwd / user-data-dir
        // and Unix paths are capped near 108 bytes, so keep both short.
        let stage = StageDir::create_short()?;
        let profile = stage.path.join("p");
        std::fs::create_dir_all(&profile)?;
        link_mounts_into_stage(&stage, mounts)?;
        let target = resolve_browser_target(vfs, mounts, &stage, args)?;
        let timeout_ms = self.adapter_timeout(args, "browser");
        let launch = cdp::launch_opts_from_args(args)?;
        let output = arg_str(args, "output");

        let (cmd_args, capture_stdout_to) = match tool {
            "headless_browser_dump_dom" => (
                browser::dump_dom_args_with(&profile, &target, launch),
                output.clone(),
            ),
            "headless_browser_screenshot" => {
                let output = output.clone().unwrap_or_else(|| "screenshot.png".into());
                let width = arg_u64(args, "width").unwrap_or(1280) as u32;
                let height = arg_u64(args, "height").unwrap_or(720) as u32;
                let staged_out = stage.path.join(&output);
                if let Some(parent) = staged_out.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                (
                    browser::screenshot_args_with(
                        &profile, &target, &staged_out, width, height, launch,
                    ),
                    Some(output),
                )
            }
            "headless_browser_pdf" => {
                let output = output.clone().unwrap_or_else(|| "page.pdf".into());
                let staged_out = stage.path.join(&output);
                if let Some(parent) = staged_out.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                (
                    browser::pdf_args_with(&profile, &target, &staged_out, launch),
                    Some(output),
                )
            }
            _ => unreachable!(),
        };

        let started = std::time::Instant::now();
        let artifact = match tool {
            "headless_browser_dump_dom" => BrowserArtifact::DumpDom,
            "headless_browser_screenshot" => {
                let output = output.clone().unwrap_or_else(|| "screenshot.png".into());
                BrowserArtifact::Files(vec![
                    stage.path.join(&output),
                    stage.path.join("screenshot.png"),
                ])
            }
            "headless_browser_pdf" => {
                let output = output.clone().unwrap_or_else(|| "page.pdf".into());
                BrowserArtifact::Files(vec![stage.path.join(&output)])
            }
            _ => unreachable!(),
        };
        let exec = spawn_browser(
            &binary,
            &cmd_args,
            &stage.path,
            timeout_ms,
            self.policy.stdout_limit,
            self.policy.stderr_limit,
            artifact,
        )
        .await?;

        let mut outputs = Vec::new();
        if tool == "headless_browser_dump_dom" {
            if let Some(path) = capture_stdout_to {
                vfs.write(&path, exec.stdout.as_bytes())?;
                outputs.push(path);
            }
        } else if let Some(path) = capture_stdout_to {
            let staged = stage.path.join(&path);
            if staged.exists() {
                stage.import_file(vfs, &staged, &path, self.policy.max_output_bytes)?;
                outputs.push(path);
            } else if tool == "headless_browser_screenshot" {
                // Some Chromium builds write screenshot.png in cwd.
                let fallback = stage.path.join("screenshot.png");
                if fallback.exists() {
                    stage.import_file(vfs, &fallback, &path, self.policy.max_output_bytes)?;
                    outputs.push(path);
                } else {
                    return Err(OsMiniError::NotFound(
                        "browser did not produce the expected output file".into(),
                    ));
                }
            } else {
                return Err(OsMiniError::NotFound(
                    "browser did not produce the expected output file".into(),
                ));
            }
        }

        let snapshot_id = maybe_snapshot(vfs, snapshot)?;
        Ok(AdapterRunResult {
            adapter: "browser".into(),
            tool: tool.into(),
            binary: binary.display().to_string(),
            args: cmd_args,
            status: exec.status,
            stdout: exec.stdout,
            stderr: exec.stderr,
            outputs,
            snapshot_id,
            duration_ms: started.elapsed().as_millis() as u64,
        })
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
        let binary = discover_browser(&self.file_config).ok_or_else(|| {
            OsMiniError::NotFound("no Chromium/Chrome/Edge binary discovered".into())
        })?;
        let steps = cdp::parse_steps(args)?;
        let launch = cdp::launch_opts_from_args(args)?;
        let timeout_ms = self.adapter_timeout(args, "browser");
        let stage = StageDir::create_short()?;
        let profile = stage.path.join("p");
        std::fs::create_dir_all(&profile)?;
        link_mounts_into_stage(&stage, mounts)?;
        let cmd_args = browser::interactive_args(&profile, launch);
        let started = std::time::Instant::now();
        let mut child = spawn_browser_daemon(&binary, &cmd_args, &stage.path)?;
        let outcome = async {
            let port = cdp::wait_for_debug_port(&profile, timeout_ms.min(15_000)).await?;
            let ws_url = cdp::discover_page_ws(port).await?;
            let mut client = cdp::CdpClient::connect(&ws_url).await?;
            let resolve_html = |path: &str| resolve_input_file(vfs, mounts, &stage, path);
            let ctx = cdp::InteractContext {
                vfs,
                resolve_html: &resolve_html,
            };
            let run = cdp::run_steps(&mut client, &ctx, &steps, launch.wait_ms);
            tokio::time::timeout(Duration::from_millis(timeout_ms.max(1)), run)
                .await
                .map_err(|_| OsMiniError::Timeout(timeout_ms))?
        }
        .await;
        kill_process_tree(&mut child).await;
        let _ = child.wait().await;
        let (step_results, outputs, last_dom) = outcome?;
        let snapshot_id = maybe_snapshot(vfs, snapshot)?;
        Ok(AdapterRunResult {
            adapter: "browser".into(),
            tool: "headless_browser_interact".into(),
            binary: binary.display().to_string(),
            args: cmd_args,
            status: 0,
            stdout: serde_json::to_string_pretty(&json!({
                "steps": step_results,
                "dom": last_dom,
            }))?,
            stderr: String::new(),
            outputs,
            snapshot_id,
            duration_ms: started.elapsed().as_millis() as u64,
        })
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
        let binary = discover_blender(&self.file_config)
            .ok_or_else(|| OsMiniError::NotFound("no Blender binary discovered".into()))?;
        let stage = StageDir::create(&self.runs_root())?;
        link_mounts_into_stage(&stage, mounts)?;
        let timeout_ms = self.adapter_timeout(args, "blender");
        let output = arg_str(args, "output").unwrap_or_else(|| "render.png".into());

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
            .ok_or_else(|| OsMiniError::NotFound(format!("custom adapter {name}")))?;
        let binary = discover_custom(&self.file_config, &cfg)
            .ok_or_else(|| OsMiniError::NotFound(format!("binary for custom adapter {name}")))?;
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

fn discover_browser(cfg: &AdapterFileConfig) -> Option<PathBuf> {
    let override_path = cfg.overrides.get("browser").map(PathBuf::from);
    let extra: Vec<PathBuf> = cfg.extra_paths.iter().map(PathBuf::from).collect();
    find_binary(
        browser_binary_names(),
        override_path.as_deref(),
        &extra,
        &browser_standard_locations(),
    )
}

fn discover_blender(cfg: &AdapterFileConfig) -> Option<PathBuf> {
    let override_path = cfg.overrides.get("blender").map(PathBuf::from);
    let extra: Vec<PathBuf> = cfg.extra_paths.iter().map(PathBuf::from).collect();
    find_binary(
        blender_binary_names(),
        override_path.as_deref(),
        &extra,
        &blender_standard_locations(),
    )
}

fn discover_custom(cfg: &AdapterFileConfig, custom: &CustomAdapterConfig) -> Option<PathBuf> {
    if let Some(over) = cfg.overrides.get(&custom.name) {
        let path = PathBuf::from(over);
        if discover::is_executable(&path) {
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
    find_binary(&names, override_ref, &extra, &[])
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

struct ExecOut {
    status: i32,
    stdout: String,
    stderr: String,
}

enum BrowserArtifact {
    DumpDom,
    Files(Vec<PathBuf>),
}

async fn spawn_headless(
    program: &Path,
    args: &[String],
    cwd: &Path,
    timeout_ms: u64,
    stdout_limit: usize,
    stderr_limit: usize,
) -> Result<ExecOut> {
    spawn_adapter(
        program,
        args,
        cwd,
        timeout_ms,
        stdout_limit,
        stderr_limit,
        None,
    )
    .await
}

fn spawn_browser_daemon(program: &Path, args: &[String], cwd: &Path) -> Result<Child> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .kill_on_drop(true);
    apply_adapter_env(&mut cmd, cwd);
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    cmd.spawn()
        .map_err(|e| OsMiniError::Other(format!("failed to spawn '{}': {e}", program.display())))
}

async fn spawn_browser(
    program: &Path,
    args: &[String],
    cwd: &Path,
    timeout_ms: u64,
    stdout_limit: usize,
    stderr_limit: usize,
    artifact: BrowserArtifact,
) -> Result<ExecOut> {
    spawn_adapter(
        program,
        args,
        cwd,
        timeout_ms,
        stdout_limit,
        stderr_limit,
        Some(artifact),
    )
    .await
}

async fn spawn_adapter(
    program: &Path,
    args: &[String],
    cwd: &Path,
    timeout_ms: u64,
    stdout_limit: usize,
    stderr_limit: usize,
    artifact: Option<BrowserArtifact>,
) -> Result<ExecOut> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .kill_on_drop(true);
    apply_adapter_env(&mut cmd, cwd);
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
    let mut last_sizes: Vec<Option<u64>> = Vec::new();
    let mut wait = Box::pin(child.wait());
    let outcome = loop {
        tokio::select! {
            status = &mut wait => {
                break WaitOutcome::Exited(status);
            }
            _ = tokio::time::sleep_until(deadline) => {
                break WaitOutcome::TimedOut;
            }
            _ = tokio::time::sleep(Duration::from_millis(50)), if artifact.is_some() => {
                if let Some(kind) = artifact.as_ref() {
                    let stdout_now = stdout_buf.lock().clone();
                    if browser_artifact_ready(kind, &stdout_now, &mut last_sizes) {
                        // Give Chrome a brief moment to finish flushing the artifact.
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        break WaitOutcome::ArtifactReady;
                    }
                }
            }
        }
    };

    match outcome {
        WaitOutcome::Exited(Ok(status)) => {
            let _ = stdout_task.await;
            let _ = stderr_task.await;
            let stdout = stdout_buf.lock().clone();
            let stderr = stderr_buf.lock().clone();
            let code = status.code().unwrap_or(1);
            if code != 0 {
                return Err(OsMiniError::Other(format!(
                    "adapter exited with status {code}: {}",
                    String::from_utf8_lossy(&stderr)
                )));
            }
            Ok(ExecOut {
                status: code,
                stdout: String::from_utf8_lossy(&stdout).into_owned(),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
            })
        }
        WaitOutcome::Exited(Err(e)) => Err(e.into()),
        WaitOutcome::ArtifactReady => {
            drop(wait);
            kill_process_tree(&mut child).await;
            let _ = child.wait().await;
            let _ = stdout_task.await;
            let _ = stderr_task.await;
            let stdout = stdout_buf.lock().clone();
            let stderr = stderr_buf.lock().clone();
            Ok(ExecOut {
                status: 0,
                stdout: String::from_utf8_lossy(&stdout).into_owned(),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
            })
        }
        WaitOutcome::TimedOut => {
            drop(wait);
            kill_process_tree(&mut child).await;
            let _ = child.wait().await;
            let _ = stdout_task.await;
            let _ = stderr_task.await;
            Err(OsMiniError::Timeout(timeout_ms))
        }
    }
}

enum WaitOutcome {
    Exited(std::io::Result<std::process::ExitStatus>),
    ArtifactReady,
    TimedOut,
}

fn browser_artifact_ready(
    artifact: &BrowserArtifact,
    stdout: &[u8],
    last_sizes: &mut Vec<Option<u64>>,
) -> bool {
    match artifact {
        BrowserArtifact::DumpDom => {
            let lower: Vec<u8> = stdout.iter().map(|b| b.to_ascii_lowercase()).collect();
            lower.windows(7).any(|w| w == b"</html>")
        }
        BrowserArtifact::Files(paths) => {
            if last_sizes.len() != paths.len() {
                last_sizes.resize(paths.len(), None);
            }
            for (idx, path) in paths.iter().enumerate() {
                let size = std::fs::metadata(path)
                    .ok()
                    .filter(|m| m.is_file())
                    .map(|m| m.len());
                if let Some(len) = size {
                    if len > 0 && last_sizes[idx] == Some(len) {
                        return true;
                    }
                }
                last_sizes[idx] = size;
            }
            false
        }
    }
}

async fn kill_process_tree(child: &mut Child) {
    if let Some(pid) = child.id() {
        #[cfg(unix)]
        {
            // procps `kill -KILL -PID` does not signal the group; `--` is required.
            let _ = std::process::Command::new("kill")
                .args(["-KILL", "--", &format!("-{pid}")])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    let _ = child.start_kill();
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
    #[cfg(windows)]
    {
        for key in [
            "SystemRoot",
            "windir",
            "PATHEXT",
            "ComSpec",
            "LOCALAPPDATA",
            "PROGRAMFILES",
            "ProgramFiles",
            "USERPROFILE",
        ] {
            if let Ok(val) = std::env::var(key) {
                cmd.env(key, val);
            }
        }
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
    vec![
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
                "gpu":{"type":"boolean"}, "wait_ms":{"type":"integer"}
            }}
        }),
        json!({
            "name": "headless_browser_screenshot",
            "description": "Capture a PNG screenshot into the session VFS",
            "inputSchema": {"type":"object","properties":{
                "session": session, "url":{"type":"string"}, "html_path":{"type":"string"},
                "output":{"type":"string"}, "width":{"type":"integer"}, "height":{"type":"integer"},
                "snapshot":{"type":"boolean"}, "gpu":{"type":"boolean"}, "wait_ms":{"type":"integer"},
                "timeout_ms":{"type":"integer"}
            }}
        }),
        json!({
            "name": "headless_browser_pdf",
            "description": "Export a page to PDF in the session VFS",
            "inputSchema": {"type":"object","properties":{
                "session": session, "url":{"type":"string"}, "html_path":{"type":"string"},
                "output":{"type":"string"}, "snapshot":{"type":"boolean"},
                "gpu":{"type":"boolean"}, "wait_ms":{"type":"integer"}, "timeout_ms":{"type":"integer"}
            }}
        }),
        json!({
            "name": "headless_browser_interact",
            "description": "Drive headless Chrome over the DevTools Protocol with a JSON list of steps",
            "inputSchema": {"type":"object","properties":{
                "session": session, "steps":{"type":"array"}, "gpu":{"type":"boolean"},
                "wait_ms":{"type":"integer"}, "timeout_ms":{"type":"integer"}, "snapshot":{"type":"boolean"}
            }, "required":["steps"]}
        }),
        json!({
            "name": "headless_blender_render",
            "description": "Render a .blend scene headlessly into the VFS",
            "inputSchema": {"type":"object","properties":{
                "session": session, "scene":{"type":"string"}, "output":{"type":"string"},
                "frame":{"type":"integer"}, "frame_start":{"type":"integer"}, "frame_end":{"type":"integer"},
                "animation":{"type":"boolean"}, "engine":{"type":"string"}, "device":{"type":"string"},
                "snapshot":{"type":"boolean"}, "timeout_ms":{"type":"integer"}
            }, "required":["scene"]}
        }),
        json!({
            "name": "headless_blender_python",
            "description": "Run a Python script in background Blender against VFS files",
            "inputSchema": {"type":"object","properties":{
                "session": session, "script":{"type":"string"}, "scene":{"type":"string"},
                "output":{"type":"string"}, "args":{"type":"array"}, "outputs":{"type":"array"},
                "snapshot":{"type":"boolean"}
            }, "required":["script"]}
        }),
        json!({
            "name": "headless_custom_run",
            "description": "Run a configured custom headless CLI with VFS staging",
            "inputSchema": {"type":"object","properties":{
                "session": session, "name":{"type":"string"}, "args":{"type":"array"},
                "inputs":{"type":"array"}, "outputs":{"type":"array"},
                "stage_workspace":{"type":"boolean"}, "snapshot":{"type":"boolean"}
            }, "required":["name"]}
        }),
    ]
}
