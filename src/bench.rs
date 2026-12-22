use crate::config::{Capabilities, KernelConfig};
use crate::error::{OsMiniError, Result};
use crate::kernel::Kernel;
use crate::wasm::bench_fib_wat;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const FIB_N: i32 = 28;

#[derive(Debug, Clone)]
pub struct BenchConfig {
    pub work_dir: PathBuf,
    pub binary: PathBuf,
    pub json: bool,
    pub quick: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostInfo {
    pub os: String,
    pub arch: String,
    pub cpu_model: String,
    pub cpu_count: usize,
    pub memory_mib: u64,
    pub hostname: String,
    pub kernel: String,
    pub docker: String,
    pub git: String,
    pub python: String,
    pub chrome: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SampleStats {
    pub name: String,
    pub unit: String,
    pub samples: usize,
    pub median_us: Option<u64>,
    pub p95_us: Option<u64>,
    pub min_us: Option<u64>,
    pub max_us: Option<u64>,
    pub available: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Comparison {
    pub benchmark: String,
    pub candidate: String,
    pub baseline: String,
    pub candidate_median_us: Option<u64>,
    pub baseline_median_us: Option<u64>,
    pub candidate_p95_us: Option<u64>,
    pub baseline_p95_us: Option<u64>,
    pub speedup: Option<f64>,
    pub pct_faster: Option<f64>,
    pub pct_time_saved: Option<f64>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DensityResult {
    pub sessions: usize,
    pub wall_us: u64,
    pub wall_ms: f64,
    pub throughput_sps: f64,
    pub rss_mib: f64,
    pub peak_rss_mib: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchReport {
    pub generated_unix_ms: u64,
    pub binary: String,
    pub profile_hint: String,
    pub quick: bool,
    pub host: HostInfo,
    pub measurements: Vec<SampleStats>,
    pub comparisons: Vec<Comparison>,
    pub density: Vec<DensityResult>,
    pub markdown: String,
}

pub async fn run_bench(cfg: BenchConfig) -> Result<BenchReport> {
    fs::create_dir_all(&cfg.work_dir)?;
    let host = collect_host_info();
    let iters = if cfg.quick { 5 } else { 21 };
    let snap_iters = if cfg.quick { 3 } else { 15 };
    let browser_iters = if cfg.quick { 0 } else { 5 };
    let file_counts: &[usize] = if cfg.quick { &[12] } else { &[50, 200] };

    let mut measurements = Vec::new();
    let mut comparisons = Vec::new();

    let warm = measure_warm_session(&cfg, iters).await?;
    let cold = measure_cold_cli(&cfg, iters)?;
    let shell = measure_native_shell(iters)?;
    let docker = measure_docker(iters)?;
    measurements.extend([warm.clone(), cold.clone(), shell.clone(), docker.clone()]);
    comparisons.push(compare(
        "Isolated session startup (warm in-process)",
        &warm,
        &shell,
    ));
    comparisons.push(compare(
        "Isolated session startup (cold CLI process)",
        &cold,
        &shell,
    ));
    comparisons.push(compare(
        "Isolated session startup vs Docker",
        &cold,
        &docker,
    ));

    for &count in file_counts {
        for dirty in [DirtySet::All, DirtySet::Sparse] {
            let vfs = measure_vfs_snapshot(&cfg, count, snap_iters, dirty).await?;
            let copy = measure_native_copy(&cfg, count, snap_iters, dirty)?;
            let git = measure_git_snapshot(&cfg, count, snap_iters, dirty)?;
            measurements.extend([vfs.clone(), copy.clone(), git.clone()]);
            let label = match dirty {
                DirtySet::All => format!("Workspace snapshot+rollback ({count} files)"),
                DirtySet::Sparse => {
                    format!("Workspace snapshot+rollback ({count} files, 5 changed)")
                }
            };
            comparisons.push(compare(&format!("{label} vs directory copy"), &vfs, &copy));
            comparisons.push(compare(&format!("{label} vs git"), &vfs, &git));
        }
    }

    let wasm_cold = measure_wasm(&cfg, iters, false).await?;
    let wasm_warm = measure_wasm(&cfg, iters, true).await?;
    let native_script = measure_native_script(iters)?;
    let native_startup = measure_native_script_startup(iters)?;
    measurements.extend([
        wasm_cold.clone(),
        wasm_warm.clone(),
        native_script.clone(),
        native_startup,
    ]);
    comparisons.push(compare(
        "Sandboxed compute cold compile vs native script",
        &wasm_cold,
        &native_script,
    ));
    comparisons.push(compare(
        "Sandboxed compute warm cached vs native script",
        &wasm_warm,
        &native_script,
    ));

    let density_counts: &[usize] = if cfg.quick { &[4] } else { &[20, 50] };
    let mut density = Vec::new();
    for &n in density_counts {
        density.push(measure_density(&cfg, n).await?);
    }

    if browser_iters > 0 {
        let dump = measure_browser(&cfg, "headless_browser_dump_dom", browser_iters).await?;
        let shot = measure_browser(&cfg, "headless_browser_screenshot", browser_iters).await?;
        measurements.push(dump);
        measurements.push(shot);
    } else {
        measurements.push(unavailable(
            "headless_browser_dump_dom",
            "skipped in --quick mode",
        ));
        measurements.push(unavailable(
            "headless_browser_screenshot",
            "skipped in --quick mode",
        ));
    }

    let mut report = BenchReport {
        generated_unix_ms: now_ms(),
        binary: cfg.binary.display().to_string(),
        profile_hint: "Run against a --release build for public numbers".into(),
        quick: cfg.quick,
        host,
        measurements,
        comparisons,
        density,
        markdown: String::new(),
    };
    report.markdown = render_markdown(&report);
    Ok(report)
}

pub fn render_markdown(report: &BenchReport) -> String {
    let mut out = String::new();
    out.push_str("# OSminiAI benchmark report\n\n");
    out.push_str(&format!(
        "- Generated unix ms: `{}`\n- Binary: `{}`\n- Quick mode: `{}`\n",
        report.generated_unix_ms, report.binary, report.quick
    ));
    out.push_str(&format!(
        "- Host: {} {} | {} | {} cores | {} MiB RAM | {}\n",
        report.host.os,
        report.host.arch,
        report.host.cpu_model,
        report.host.cpu_count,
        report.host.memory_mib,
        report.host.kernel
    ));
    out.push_str(&format!(
        "- Tools: docker={}, git={}, python={}, chrome={}\n\n",
        report.host.docker, report.host.git, report.host.python, report.host.chrome
    ));
    out.push_str("## Head-to-head comparison\n\n");
    out.push_str("| Benchmark | Candidate median | Baseline median | Candidate p95 | Baseline p95 | Speedup | % faster | % time saved |\n");
    out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    for row in &report.comparisons {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
            row.benchmark,
            fmt_opt_us(row.candidate_median_us, row.note.as_deref()),
            fmt_opt_us(row.baseline_median_us, row.note.as_deref()),
            fmt_opt_us(row.candidate_p95_us, None),
            fmt_opt_us(row.baseline_p95_us, None),
            fmt_opt_f(row.speedup, "x"),
            fmt_opt_pct(row.pct_faster),
            fmt_opt_pct(row.pct_time_saved),
        ));
        if let Some(note) = &row.note {
            out.push_str(&format!("| _{note}_ |  |  |  |  |  |  |  |\n"));
        }
    }

    out.push_str("\n## Raw measurements\n\n");
    out.push_str("| Measurement | Samples | Median | p95 | Min | Max | Notes |\n");
    out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | --- |\n");
    for m in &report.measurements {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} |\n",
            m.name,
            m.samples,
            fmt_opt_us(m.median_us, m.note.as_deref()),
            fmt_opt_us(m.p95_us, None),
            fmt_opt_us(m.min_us, None),
            fmt_opt_us(m.max_us, None),
            m.note.clone().unwrap_or_default()
        ));
    }

    out.push_str("\n## Multi-agent density\n\n");
    out.push_str("| Sessions | Wall clock | Throughput | RSS | Peak RSS |\n");
    out.push_str("| ---: | ---: | ---: | ---: | ---: |\n");
    for d in &report.density {
        out.push_str(&format!(
            "| {} | {:.2} ms | {:.2} sessions/s | {:.2} MiB | {:.2} MiB |\n",
            d.sessions, d.wall_ms, d.throughput_sps, d.rss_mib, d.peak_rss_mib
        ));
    }
    out.push('\n');
    out.push_str("Speedup = baseline median / candidate median. ");
    out.push_str("% faster and % time saved = (baseline − candidate) / baseline × 100. ");
    out.push_str("Negative values mean the candidate took longer than the baseline.\n\n");
    out.push_str("## Methodology notes\n\n");
    out.push_str("- Warm session startup creates an isolated OSminiAI session inside an already-booted kernel. Cold CLI startup includes process spawn, kernel boot, and the first VFS write.\n");
    out.push_str(
        "- Native shell baseline is `sh -c true` on Unix and `cmd /C exit 0` on Windows.\n",
    );
    out.push_str("- Snapshot comparisons time snapshot/backup + modify + rollback/restore on the same mixed-size corpus. The all-files rows rewrite every file. The 5-changed rows rewrite five files so diff-based rollback can skip the rest. Directory copy and Git still restore the whole tree.\n");
    out.push_str("- Wasm compute is in-process. The native script baseline is a fresh `python3`/`python`/`sh` subprocess running the same iterative Fibonacci(28), so it includes interpreter startup.\n");
    out.push_str("- Snapshot engine uses content-addressed blobs, metadata-only manifests, and diff-based rollback that rewrites only changed, added, or deleted files.\n");
    out.push_str("- Docker/Podman baseline pre-pulls `alpine` and then times `run --rm alpine true`. The row is N/A when no container runtime can start.\n");
    out.push_str("- Chrome rows are N/A when those tools are missing. Browser timings are end-to-end adapter latency on a local VFS HTML+JS page.\n");
    out
}

async fn measure_warm_session(cfg: &BenchConfig, iters: usize) -> Result<SampleStats> {
    let home = cfg.work_dir.join("warm-session");
    let kernel = boot_kernel(&home).await?;
    for i in 0..2 {
        kernel.create_session(
            Some(&format!("warm-setup-{i}")),
            "setup",
            Capabilities::all(),
        )?;
    }
    let mut samples = Vec::new();
    for i in 0..iters {
        let id = format!("warm-{i}-{}", now_ms());
        let started = Instant::now();
        kernel.create_session(Some(&id), "bench", Capabilities::all())?;
        samples.push(started.elapsed().as_micros() as u64);
    }
    Ok(stats("osminiai_session_create_warm", samples, None))
}

fn measure_cold_cli(cfg: &BenchConfig, iters: usize) -> Result<SampleStats> {
    if !cfg.binary.is_file() {
        return Ok(unavailable(
            "osminiai_cli_cold_start",
            "benchmark binary path is missing",
        ));
    }
    let mut samples = Vec::new();
    for i in 0..iters + 1 {
        let home = cfg.work_dir.join(format!("cold-cli-{i}"));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home)?;
        let started = Instant::now();
        let status = Command::new(&cfg.binary)
            .args([
                "--home",
                home.to_str().unwrap_or("."),
                "--memory-only",
                "vfs",
                "write",
                "boot.txt",
                "ok",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        let elapsed = started.elapsed().as_micros() as u64;
        if !status.success() {
            return Err(OsMiniError::Other("cold CLI session start failed".into()));
        }
        if i > 0 {
            samples.push(elapsed);
        }
    }
    Ok(stats("osminiai_cli_cold_start", samples, None))
}

fn measure_native_shell(iters: usize) -> Result<SampleStats> {
    let mut samples = Vec::new();
    for i in 0..iters + 1 {
        let started = Instant::now();
        let status = native_shell_command().status()?;
        let elapsed = started.elapsed().as_micros() as u64;
        if !status.success() {
            return Err(OsMiniError::Other("native shell spawn failed".into()));
        }
        if i > 0 {
            samples.push(elapsed);
        }
    }
    Ok(stats("native_shell_spawn", samples, None))
}

fn native_shell_command() -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "exit", "0"]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "true"]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }
}

fn measure_docker(iters: usize) -> Result<SampleStats> {
    let Some(runtime) = detect_container_runtime() else {
        return Ok(unavailable(
            "docker_alpine_true",
            "Docker/Podman is not installed or the daemon is unavailable",
        ));
    };
    if let Err(note) = pre_pull_alpine(&runtime) {
        return Ok(unavailable("docker_alpine_true", &note));
    }
    let mut samples = Vec::new();
    for i in 0..iters + 1 {
        let started = Instant::now();
        let status = container_run_true(&runtime)?;
        let elapsed = started.elapsed().as_micros() as u64;
        if !status.success() {
            return Ok(unavailable(
                "docker_alpine_true",
                &format!(
                    "{} run --rm alpine true failed after the image was pulled",
                    runtime.label
                ),
            ));
        }
        if i > 0 {
            samples.push(elapsed);
        }
    }
    Ok(stats(
        "docker_alpine_true",
        samples,
        Some(format!("runtime={}", runtime.label)),
    ))
}

struct ContainerRuntime {
    program: String,
    prefix: Vec<String>,
    label: String,
}

fn detect_container_runtime() -> Option<ContainerRuntime> {
    for (program, label) in [("docker", "docker"), ("podman", "podman")] {
        if which(program).is_none() {
            continue;
        }
        if runtime_info_ok(program, &[]) {
            return Some(ContainerRuntime {
                program: program.into(),
                prefix: vec![],
                label: label.into(),
            });
        }
        if which("sudo").is_some() && runtime_info_ok("sudo", &["-n", program]) {
            return Some(ContainerRuntime {
                program: "sudo".into(),
                prefix: vec!["-n".into(), program.into()],
                label: format!("sudo {label}"),
            });
        }
    }
    None
}

fn runtime_info_ok(program: &str, prefix: &[&str]) -> bool {
    Command::new(program)
        .args(prefix)
        .arg("info")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn pre_pull_alpine(runtime: &ContainerRuntime) -> std::result::Result<(), String> {
    let status = Command::new(&runtime.program)
        .args(&runtime.prefix)
        .args(["pull", "alpine"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .status()
        .map_err(|e| format!("{} pull alpine failed: {e}", runtime.label))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "{} pull alpine failed; image is not available locally",
            runtime.label
        ))
    }
}

fn container_run_true(runtime: &ContainerRuntime) -> Result<std::process::ExitStatus> {
    Ok(Command::new(&runtime.program)
        .args(&runtime.prefix)
        .args(["run", "--rm", "alpine", "true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?)
}

#[derive(Clone, Copy)]
enum DirtySet {
    All,
    Sparse,
}

impl DirtySet {
    fn suffix(self) -> &'static str {
        match self {
            Self::All => "",
            Self::Sparse => "_sparse",
        }
    }

    fn count(self, files: usize) -> usize {
        match self {
            Self::All => files,
            Self::Sparse => dirty_file_count(files),
        }
    }
}

async fn measure_vfs_snapshot(
    cfg: &BenchConfig,
    files: usize,
    iters: usize,
    dirty: DirtySet,
) -> Result<SampleStats> {
    let home = cfg
        .work_dir
        .join(format!("vfs-snap-{files}{}", dirty.suffix()));
    let kernel = boot_kernel(&home).await?;
    let session = "snap";
    kernel.create_session(Some(session), session, Capabilities::all())?;
    write_mixed_vfs(&kernel, session, files)?;
    let mut samples = Vec::new();
    for i in 0..iters + 1 {
        let started = Instant::now();
        let snap = kernel.snapshot_create(session, Some("bench"))?;
        modify_mixed_vfs(&kernel, session, dirty.count(files))?;
        kernel.snapshot_rollback(session, &snap.id)?;
        let elapsed = started.elapsed().as_micros() as u64;
        if i > 0 {
            samples.push(elapsed);
        }
    }
    Ok(stats(
        &format!("osminiai_vfs_snapshot_rollback_{files}{}", dirty.suffix()),
        samples,
        None,
    ))
}

fn measure_native_copy(
    cfg: &BenchConfig,
    files: usize,
    iters: usize,
    dirty: DirtySet,
) -> Result<SampleStats> {
    let root = cfg
        .work_dir
        .join(format!("native-copy-{files}{}", dirty.suffix()));
    let workspace = root.join("workspace");
    let backup = root.join("backup");
    let _ = fs::remove_dir_all(&root);
    write_mixed_dir(&workspace, files)?;
    let mut samples = Vec::new();
    for i in 0..iters + 1 {
        let started = Instant::now();
        let _ = fs::remove_dir_all(&backup);
        copy_dir(&workspace, &backup)?;
        modify_mixed_dir(&workspace, dirty.count(files))?;
        let _ = fs::remove_dir_all(&workspace);
        copy_dir(&backup, &workspace)?;
        let elapsed = started.elapsed().as_micros() as u64;
        if i > 0 {
            samples.push(elapsed);
        }
    }
    Ok(stats(
        &format!("native_dir_copy_restore_{files}{}", dirty.suffix()),
        samples,
        None,
    ))
}

fn measure_git_snapshot(
    cfg: &BenchConfig,
    files: usize,
    iters: usize,
    dirty: DirtySet,
) -> Result<SampleStats> {
    if which("git").is_none() {
        return Ok(unavailable(
            &format!("git_commit_reset_{files}{}", dirty.suffix()),
            "git is not installed on this host",
        ));
    }
    let repo = cfg
        .work_dir
        .join(format!("git-snap-{files}{}", dirty.suffix()));
    let _ = fs::remove_dir_all(&repo);
    write_mixed_dir(&repo, files)?;
    git(&repo, &["init"])?;
    git(&repo, &["config", "user.email", "bench@osminiai.local"])?;
    git(&repo, &["config", "user.name", "osminiai-bench"])?;
    git(&repo, &["add", "-A"])?;
    git(&repo, &["commit", "-m", "baseline"])?;
    let mut samples = Vec::new();
    for i in 0..iters + 1 {
        let started = Instant::now();
        git(&repo, &["add", "-A"])?;
        git(
            &repo,
            &["commit", "--allow-empty", "-m", &format!("snap-{i}")],
        )?;
        modify_mixed_dir(&repo, dirty.count(files))?;
        git(&repo, &["reset", "--hard", "HEAD"])?;
        git(&repo, &["clean", "-fd"])?;
        let elapsed = started.elapsed().as_micros() as u64;
        if i > 0 {
            samples.push(elapsed);
        }
    }
    Ok(stats(
        &format!("git_commit_reset_{files}{}", dirty.suffix()),
        samples,
        None,
    ))
}

async fn measure_wasm(cfg: &BenchConfig, iters: usize, warm: bool) -> Result<SampleStats> {
    let home = cfg
        .work_dir
        .join(if warm { "wasm-warm" } else { "wasm-cold" });
    let kernel = boot_kernel(&home).await?;
    let session = "wasm";
    kernel.create_session(Some(session), session, Capabilities::all())?;
    if warm {
        kernel.wasm_run(
            session,
            bench_fib_wat().as_bytes(),
            &[],
            &[],
            Some("fib"),
            &[FIB_N],
            Some(50_000_000),
            Some(5_000),
        )?;
    }
    let mut samples = Vec::new();
    for i in 0..iters + 1 {
        if !warm {
            kernel.wasm_clear_cache();
        }
        let started = Instant::now();
        let result = kernel.wasm_run(
            session,
            bench_fib_wat().as_bytes(),
            &[],
            &[],
            Some("fib"),
            &[FIB_N],
            Some(50_000_000),
            Some(5_000),
        )?;
        let elapsed = started.elapsed().as_micros() as u64;
        if result.result.as_deref() != Some("I32(317811)") {
            return Err(OsMiniError::Other(format!(
                "unexpected fib result {:?}",
                result.result
            )));
        }
        if i > 0 {
            samples.push(elapsed);
        }
    }
    Ok(stats(
        if warm {
            "osminiai_wasm_fib_warm"
        } else {
            "osminiai_wasm_fib_cold"
        },
        samples,
        None,
    ))
}

fn measure_native_script_startup(iters: usize) -> Result<SampleStats> {
    let Some(program) = native_script_program() else {
        return Ok(unavailable(
            "native_script_startup",
            "neither python3 nor a POSIX shell is available",
        ));
    };
    let args = native_startup_args(&program);
    let mut samples = Vec::new();
    for i in 0..iters + 1 {
        let started = Instant::now();
        let status = Command::new(&program)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        let elapsed = started.elapsed().as_micros() as u64;
        if !status.success() {
            return Err(OsMiniError::Other(
                "native script startup probe failed".into(),
            ));
        }
        if i > 0 {
            samples.push(elapsed);
        }
    }
    Ok(stats(
        "native_script_startup",
        samples,
        Some(format!("interpreter={program}")),
    ))
}

fn native_script_program() -> Option<String> {
    for candidate in ["python3", "python"] {
        if which(candidate).is_some() {
            return Some(candidate.into());
        }
    }
    #[cfg(windows)]
    {
        if which("py").is_some() {
            return Some("py".into());
        }
        None
    }
    #[cfg(not(windows))]
    {
        if which("sh").is_some() {
            Some("sh".into())
        } else {
            None
        }
    }
}

fn native_startup_args(program: &str) -> Vec<String> {
    if program == "py" {
        vec!["-3".into(), "-c".into(), "pass".into()]
    } else if program == "sh" {
        vec!["-c".into(), "true".into()]
    } else {
        vec!["-c".into(), "pass".into()]
    }
}

fn measure_native_script(iters: usize) -> Result<SampleStats> {
    let Some((program, args)) = native_fib_command() else {
        return Ok(unavailable(
            "native_script_fib",
            "neither python3 nor a POSIX shell is available",
        ));
    };
    let mut samples = Vec::new();
    for i in 0..iters + 1 {
        let started = Instant::now();
        let output = Command::new(&program)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()?;
        let elapsed = started.elapsed().as_micros() as u64;
        if !output.status.success() {
            return Err(OsMiniError::Other(format!(
                "native fib script failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !stdout.contains("317811") {
            return Err(OsMiniError::Other(format!(
                "native fib script produced unexpected output: {stdout}"
            )));
        }
        if i > 0 {
            samples.push(elapsed);
        }
    }
    Ok(stats(
        "native_script_fib",
        samples,
        Some(format!("interpreter={program}")),
    ))
}

fn native_fib_command() -> Option<(String, Vec<String>)> {
    let py = r#"
def fib(n):
    a, b = 0, 1
    for _ in range(n):
        a, b = b, a + b
    print(a)
fib(28)
"#;
    for candidate in ["python3", "python"] {
        if which(candidate).is_some() {
            return Some((candidate.into(), vec!["-c".into(), py.into()]));
        }
    }
    #[cfg(windows)]
    {
        if which("py").is_some() {
            return Some(("py".into(), vec!["-3".into(), "-c".into(), py.into()]));
        }
        None
    }
    #[cfg(not(windows))]
    {
        if which("sh").is_some() {
            let script = "a=0; b=1; i=0; while [ $i -lt 28 ]; do t=$((a+b)); a=$b; b=$t; i=$((i+1)); done; echo $a";
            return Some(("sh".into(), vec!["-c".into(), script.into()]));
        }
        None
    }
}

async fn measure_density(cfg: &BenchConfig, sessions: usize) -> Result<DensityResult> {
    let home = cfg.work_dir.join(format!("density-{sessions}"));
    let kernel = boot_kernel(&home).await?;
    let rss_before = rss_bytes();
    let peak = Arc::new(AtomicU64::new(rss_before));
    let stop = Arc::new(AtomicBool::new(false));
    let peak_flag = peak.clone();
    let stop_flag = stop.clone();
    let sampler = std::thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            let now = rss_bytes();
            peak_flag.fetch_max(now, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    });

    let started = Instant::now();
    let mut handles = Vec::new();
    for i in 0..sessions {
        let kernel = kernel.clone();
        handles.push(tokio::task::spawn_blocking(move || -> Result<()> {
            let id = format!("agent-{i}");
            kernel.create_session(Some(&id), &id, Capabilities::all())?;
            for f in 0..5 {
                kernel.vfs_write(
                    &id,
                    &format!("work/file-{f}.txt"),
                    format!("session {id} file {f}").as_bytes(),
                )?;
            }
            let snap = kernel.snapshot_create(&id, Some("density"))?;
            kernel.wasm_run(
                &id,
                bench_fib_wat().as_bytes(),
                &[],
                &[],
                Some("fib"),
                &[FIB_N],
                Some(50_000_000),
                Some(5_000),
            )?;
            kernel.memory_set(
                &id,
                "density",
                &id,
                json!({"session": id, "ok": true}),
                vec!["bench".into()],
                None,
            )?;
            kernel.vfs_write(&id, "work/file-0.txt", b"mutated")?;
            kernel.snapshot_rollback(&id, &snap.id)?;
            Ok(())
        }));
    }
    for handle in handles {
        handle
            .await
            .map_err(|e| OsMiniError::Other(format!("density task join: {e}")))??;
    }
    let wall = started.elapsed();
    stop.store(true, Ordering::Relaxed);
    let _ = sampler.join();
    let rss_after = rss_bytes();
    peak.fetch_max(rss_after, Ordering::Relaxed);
    let wall_us = wall.as_micros() as u64;
    let throughput = if wall.as_secs_f64() > 0.0 {
        sessions as f64 / wall.as_secs_f64()
    } else {
        0.0
    };
    Ok(DensityResult {
        sessions,
        wall_us: wall_us.max(1),
        wall_ms: wall_us.max(1) as f64 / 1000.0,
        throughput_sps: throughput,
        rss_mib: rss_after as f64 / (1024.0 * 1024.0),
        peak_rss_mib: peak.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0),
    })
}

async fn measure_browser(cfg: &BenchConfig, tool: &str, iters: usize) -> Result<SampleStats> {
    let home = cfg.work_dir.join("browser");
    let kernel = boot_kernel(&home).await?;
    let available = kernel
        .adapters_list()
        .into_iter()
        .find(|a| a.id == "browser")
        .map(|a| a.available)
        .unwrap_or(false);
    if !available {
        return Ok(unavailable(
            tool,
            "Chrome/Chromium/Edge is not installed on this host",
        ));
    }
    kernel.vfs_write(
        "default",
        "page.html",
        br#"<html><body><h1>bench</h1><script>document.body.insertAdjacentHTML("beforeend","<p>js-ok</p>")</script></body></html>"#,
    )?;
    let output = if tool.ends_with("screenshot") {
        "shot.png"
    } else {
        "dom.html"
    };
    kernel
        .adapter_run(
            "default",
            tool,
            json!({"html_path":"page.html","output": output, "timeout_ms": 20000}),
        )
        .await?;
    let mut samples = Vec::new();
    for _ in 0..iters {
        let started = Instant::now();
        kernel
            .adapter_run(
                "default",
                tool,
                json!({"html_path":"page.html","output": output, "timeout_ms": 20000}),
            )
            .await?;
        samples.push(started.elapsed().as_micros() as u64);
    }
    Ok(stats(tool, samples, None))
}

async fn boot_kernel(home: &Path) -> Result<Kernel> {
    let _ = fs::remove_dir_all(home);
    fs::create_dir_all(home)?;
    let mut cfg = KernelConfig::new(home.to_path_buf());
    cfg.memory_only = true;
    Kernel::boot(cfg).await
}

fn write_mixed_vfs(kernel: &Kernel, session: &str, files: usize) -> Result<()> {
    for i in 0..files {
        let (path, bytes) = mixed_file(i);
        kernel.vfs_write(session, &path, &bytes)?;
    }
    Ok(())
}

fn modify_mixed_vfs(kernel: &Kernel, session: &str, files: usize) -> Result<()> {
    for i in 0..files {
        let (path, mut bytes) = mixed_file(i);
        if let Some(first) = bytes.first_mut() {
            *first ^= 0x5a;
        }
        kernel.vfs_write(session, &path, &bytes)?;
    }
    Ok(())
}

fn write_mixed_dir(root: &Path, files: usize) -> Result<()> {
    fs::create_dir_all(root)?;
    for i in 0..files {
        let (path, bytes) = mixed_file(i);
        let dest = root.join(&path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(dest, bytes)?;
    }
    Ok(())
}

fn modify_mixed_dir(root: &Path, files: usize) -> Result<()> {
    for i in 0..files {
        let (path, mut bytes) = mixed_file(i);
        if let Some(first) = bytes.first_mut() {
            *first ^= 0x5a;
        }
        fs::write(root.join(path), bytes)?;
    }
    Ok(())
}

fn dirty_file_count(files: usize) -> usize {
    files.min(5)
}

fn mixed_file(i: usize) -> (String, Vec<u8>) {
    let size = if i % 20 == 0 {
        128 * 1024
    } else if i % 5 == 0 {
        16 * 1024
    } else {
        512 + (i % 7) * 128
    };
    let mut bytes = vec![0u8; size];
    for (idx, slot) in bytes.iter_mut().enumerate() {
        *slot = ((i * 31 + idx * 17) % 251) as u8;
    }
    (format!("docs/file-{i:03}.bin"), bytes)
}

fn copy_dir(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in walkdir::WalkDir::new(src) {
        let entry = entry?;
        let rel = entry
            .path()
            .strip_prefix(src)
            .map_err(|e| OsMiniError::Other(e.to_string()))?;
        let target = dst.join(rel);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target)?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn git(repo: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00")
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(OsMiniError::Other(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}

fn stats(name: &str, mut samples: Vec<u64>, note: Option<String>) -> SampleStats {
    samples.sort_unstable();
    SampleStats {
        name: name.into(),
        unit: "microseconds".into(),
        samples: samples.len(),
        median_us: percentile(&samples, 50.0),
        p95_us: percentile(&samples, 95.0),
        min_us: samples.first().copied(),
        max_us: samples.last().copied(),
        available: true,
        note,
    }
}

fn unavailable(name: &str, note: &str) -> SampleStats {
    SampleStats {
        name: name.into(),
        unit: "microseconds".into(),
        samples: 0,
        median_us: None,
        p95_us: None,
        min_us: None,
        max_us: None,
        available: false,
        note: Some(note.into()),
    }
}

pub fn percentile(sorted: &[u64], pct: f64) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((pct / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    Some(sorted[idx])
}

pub fn compare(benchmark: &str, candidate: &SampleStats, baseline: &SampleStats) -> Comparison {
    let mut note = None;
    if !candidate.available {
        note = candidate.note.clone();
    } else if !baseline.available {
        note = baseline.note.clone();
    }
    let (speedup, pct_faster, pct_time_saved) = match (candidate.median_us, baseline.median_us) {
        (Some(c), Some(b)) if c > 0 && b > 0 => {
            let speedup = b as f64 / c as f64;
            let pct = (b as f64 - c as f64) / b as f64 * 100.0;
            (Some(speedup), Some(pct), Some(pct))
        }
        _ => (None, None, None),
    };
    Comparison {
        benchmark: benchmark.into(),
        candidate: candidate.name.clone(),
        baseline: baseline.name.clone(),
        candidate_median_us: candidate.median_us,
        baseline_median_us: baseline.median_us,
        candidate_p95_us: candidate.p95_us,
        baseline_p95_us: baseline.p95_us,
        speedup,
        pct_faster,
        pct_time_saved,
        note,
    }
}

fn fmt_opt_us(value: Option<u64>, _na_note: Option<&str>) -> String {
    match value {
        Some(us) => format_us(us),
        None => "N/A".into(),
    }
}

pub fn format_us(us: u64) -> String {
    if us >= 1_000_000 {
        format!("{:.2} s", us as f64 / 1_000_000.0)
    } else if us >= 1_000 {
        format!("{:.2} ms", us as f64 / 1_000.0)
    } else {
        format!("{us} µs")
    }
}

fn fmt_opt_f(value: Option<f64>, suffix: &str) -> String {
    match value {
        Some(v) => format!("{v:.2}{suffix}"),
        None => "N/A".into(),
    }
}

fn fmt_opt_pct(value: Option<f64>) -> String {
    match value {
        Some(v) => format!("{v:.1}%"),
        None => "N/A".into(),
    }
}

fn collect_host_info() -> HostInfo {
    HostInfo {
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        cpu_model: cpu_model(),
        cpu_count: std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
        memory_mib: memory_mib(),
        hostname: hostname(),
        kernel: kernel_release(),
        docker: container_runtime_status(),
        git: tool_status("git"),
        python: {
            if which("python3").is_some() {
                tool_status("python3")
            } else if which("python").is_some() {
                tool_status("python")
            } else {
                "N/A".into()
            }
        },
        chrome: chrome_status(),
    }
}

fn cpu_model() -> String {
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = fs::read_to_string("/proc/cpuinfo") {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("model name") {
                    return rest.trim().trim_start_matches(':').trim().to_string();
                }
            }
        }
    }
    std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_else(|_| "unknown".into())
}

fn memory_mib() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = fs::read_to_string("/proc/meminfo") {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    if let Some(kb) = rest.split_whitespace().next() {
                        if let Ok(kb) = kb.parse::<u64>() {
                            return kb / 1024;
                        }
                    }
                }
            }
        }
    }
    0
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| {
            fs::read_to_string("/etc/hostname")
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "unknown".into())
        })
}

fn kernel_release() -> String {
    #[cfg(unix)]
    {
        Command::new("uname")
            .arg("-sr")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| "unknown".into())
    }
    #[cfg(not(unix))]
    {
        std::env::var("OS").unwrap_or_else(|_| "windows".into())
    }
}

fn container_runtime_status() -> String {
    if let Some(runtime) = detect_container_runtime() {
        let version = Command::new(&runtime.program)
            .args(&runtime.prefix)
            .arg("--version")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.lines().next().unwrap_or("").trim().to_string())
            .unwrap_or_default();
        if version.is_empty() {
            runtime.label
        } else {
            version
        }
    } else if which("docker").is_some() || which("podman").is_some() {
        "installed but daemon unavailable".into()
    } else {
        "N/A".into()
    }
}

fn chrome_status() -> String {
    for name in [
        "google-chrome",
        "chromium",
        "chromium-browser",
        "msedge",
        "microsoft-edge",
    ] {
        if which(name).is_some() {
            return tool_status(name);
        }
    }
    "N/A".into()
}

fn tool_status(name: &str) -> String {
    match which(name) {
        Some(path) => {
            let version = Command::new(&path)
                .arg("--version")
                .output()
                .ok()
                .and_then(|o| {
                    let text = if o.stdout.is_empty() {
                        o.stderr
                    } else {
                        o.stdout
                    };
                    String::from_utf8(text).ok()
                })
                .map(|s| s.lines().next().unwrap_or("").trim().to_string())
                .unwrap_or_default();
            if version.is_empty() {
                path.display().to_string()
            } else {
                version
            }
        }
        None => "N/A".into(),
    }
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

fn rss_bytes() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = fs::read_to_string("/proc/self/status") {
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    if let Some(kb) = rest.split_whitespace().next() {
                        if let Ok(kb) = kb.parse::<u64>() {
                            return kb * 1024;
                        }
                    }
                }
            }
        }
        0
    }
    #[cfg(windows)]
    {
        windows_rss_bytes()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        0
    }
}

#[cfg(windows)]
fn windows_rss_bytes() -> u64 {
    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    #[link(name = "psapi")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessMemoryInfo(
            process: isize,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    unsafe {
        let mut counters = ProcessMemoryCounters {
            cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
            page_fault_count: 0,
            peak_working_set_size: 0,
            working_set_size: 0,
            quota_peak_paged_pool_usage: 0,
            quota_paged_pool_usage: 0,
            quota_peak_non_paged_pool_usage: 0,
            quota_non_paged_pool_usage: 0,
            pagefile_usage: 0,
            peak_pagefile_usage: 0,
        };
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) != 0 {
            counters.working_set_size as u64
        } else {
            0
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_median_and_p95() {
        let samples = [10, 20, 30, 40, 50, 60, 70, 80, 90, 100];
        assert_eq!(percentile(&samples, 50.0), Some(50));
        assert_eq!(percentile(&samples, 95.0), Some(100));
    }

    #[test]
    fn comparison_reports_speedup_and_percent() {
        let candidate = stats("cand", vec![100, 100, 100], None);
        let baseline = stats("base", vec![400, 400, 400], None);
        let row = compare("demo", &candidate, &baseline);
        assert_eq!(row.speedup, Some(4.0));
        assert_eq!(row.pct_faster, Some(75.0));
        assert_eq!(row.pct_time_saved, Some(75.0));
    }

    #[test]
    fn markdown_marks_missing_baselines() {
        let report = BenchReport {
            generated_unix_ms: 1,
            binary: "osminiai".into(),
            profile_hint: "release".into(),
            quick: true,
            host: HostInfo {
                os: "linux".into(),
                arch: "x86_64".into(),
                cpu_model: "test".into(),
                cpu_count: 1,
                memory_mib: 1024,
                hostname: "host".into(),
                kernel: "test".into(),
                docker: "N/A".into(),
                git: "git".into(),
                python: "python".into(),
                chrome: "N/A".into(),
            },
            measurements: vec![unavailable("docker_alpine_true", "Docker is not installed")],
            comparisons: vec![compare(
                "startup vs docker",
                &stats("cli", vec![1000], None),
                &unavailable("docker_alpine_true", "Docker is not installed"),
            )],
            density: vec![],
            markdown: String::new(),
        };
        let md = render_markdown(&report);
        assert!(md.contains("N/A"));
        assert!(md.contains("Docker is not installed"));
        assert!(md.contains("% time saved"));
    }
}
