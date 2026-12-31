//! `osminiai doctor`: stable environment diagnostics for browser rendering.
//!
//! Human output by default, machine-readable JSON with `--json`. The JSON
//! keeps a documented schema: a top-level `version` plus a `graphics` object
//! with the hardware GPU verdict, the bundled browser path, CPU renderer
//! readiness (SwiftShader and VROOOM), the configured/default/recommended
//! CPU renderer, and a short hint an AI can read.

use crate::adapters::vrooom::{
    self, CpuRendererChoice, VrooomStatus, VROOOM_REQUIRED_LIBS,
};
use crate::error::Result;
use serde_json::{json, Value};

pub const DEFAULT_CPU_RENDERER: &str = "auto";

pub const DOCTOR_HINT: &str = "On Linux, auto uses VROOOM when no hardware GPU is detected and vrooom.usable is true; otherwise it uses SwiftShader. Use --cpu-renderer vrooom to request VROOOM explicitly or --gpu for hardware acceleration.";

/// Injectable inputs for the pure graphics report builder.
pub struct GraphicsInputs {
    pub os: &'static str,
    pub arch: &'static str,
    pub linux: bool,
    pub hardware_gpu_detected: bool,
    pub hardware_gpu_evidence: String,
    pub bundled_browser: Option<String>,
    pub vrooom: VrooomStatus,
    pub configured: CpuRendererChoice,
}

impl GraphicsInputs {
    /// Synthetic inputs for tests (no host filesystem access).
    pub fn synthetic(os: &'static str, linux: bool) -> Self {
        Self {
            os,
            arch: "x86_64",
            linux,
            hardware_gpu_detected: false,
            hardware_gpu_evidence: String::new(),
            bundled_browser: None,
            vrooom: vrooom::vrooom_status_from(
                std::path::Path::new("/opt/osminiai/vrooom"),
                true,
                true,
                &VROOOM_REQUIRED_LIBS.iter().map(|lib| (*lib, true)).collect(),
            ),
            configured: CpuRendererChoice::Default,
        }
    }
}

/// The effective configured value: env var when set, otherwise the default.
pub fn configured_cpu_renderer_str(choice: CpuRendererChoice) -> &'static str {
    match choice {
        CpuRendererChoice::Default => DEFAULT_CPU_RENDERER,
        choice => choice.as_str(),
    }
}

/// Recommendation rule: vrooom when Linux + no hardware GPU + vrooom usable;
/// else swiftshader.
pub fn recommended_cpu_renderer_str(inputs: &GraphicsInputs) -> &'static str {
    if inputs.linux && !inputs.hardware_gpu_detected && inputs.vrooom.usable {
        "vrooom"
    } else {
        "swiftshader"
    }
}

/// Pure builder: renders the documented `graphics` object.
pub fn graphics_report(inputs: &GraphicsInputs) -> Value {
    let required_libs: Value = Value::Object(
        inputs
            .vrooom
            .required_libs
            .iter()
            .map(|(lib, resolved)| ((*lib).to_string(), Value::Bool(*resolved)))
            .collect(),
    );
    json!({
        "os": inputs.os,
        "arch": inputs.arch,
        "hardware_gpu_detected": inputs.hardware_gpu_detected,
        "hardware_gpu_evidence": inputs.hardware_gpu_evidence,
        "bundled_browser": inputs.bundled_browser,
        "cpu_renderers": {
            "swiftshader": { "available": true },
            "vrooom": {
                "installed": inputs.vrooom.installed,
                "usable": inputs.vrooom.usable,
                "icd_path": inputs.vrooom.icd_path.as_ref().map(|p| p.display().to_string()),
                "missing": inputs.vrooom.missing,
                "required_libs": required_libs,
            }
        },
        "configured_cpu_renderer": configured_cpu_renderer_str(inputs.configured),
        "default_cpu_renderer": DEFAULT_CPU_RENDERER,
        "recommended_cpu_renderer": recommended_cpu_renderer_str(inputs),
        "hint": DOCTOR_HINT,
    })
}

/// Pure top-level report builder: `{ "version": ..., "graphics": ... }`.
pub fn build_report(version: &str, inputs: &GraphicsInputs) -> Value {
    json!({
        "version": version,
        "graphics": graphics_report(inputs),
    })
}

/// Collects real inputs from this host and builds the report.
/// An invalid `OSMINIAI_CPU_RENDERER` value fails with the same clear error
/// the browser launch path produces.
pub async fn report() -> Result<Value> {
    let inputs = collect_graphics_inputs()?;
    let mut report = build_report(env!("CARGO_PKG_VERSION"), &inputs);
    report["wifi_firewall_warning"] = json!(crate::wifi_firewall::check(7429).await);
    Ok(report)
}

fn collect_graphics_inputs() -> Result<GraphicsInputs> {
    let linux = cfg!(target_os = "linux");
    let (hardware_gpu_detected, hardware_gpu_evidence) = detect_hardware_gpu_evidence();
    let bundled_browser = crate::adapters::discover::bundled_osminibrowser()
        .map(|path| path.display().to_string());
    let configured = configured_choice_from_env()?;
    let vrooom_status = if linux {
        vrooom::vrooom_status()
    } else {
        not_applicable_vrooom_status(std::env::consts::OS)
    };
    Ok(GraphicsInputs {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        linux,
        hardware_gpu_detected,
        hardware_gpu_evidence,
        bundled_browser,
        vrooom: vrooom_status,
        configured,
    })
}

fn configured_choice_from_env() -> Result<CpuRendererChoice> {
    match vrooom::cpu_renderer_env() {
        Some(raw) => vrooom::parse_cpu_renderer(&raw),
        None => Ok(CpuRendererChoice::Default),
    }
}

/// VROOOM readiness as reported on non-Linux hosts: not applicable.
pub fn not_applicable_vrooom_status(os: &str) -> VrooomStatus {
    VrooomStatus {
        dir: Some(vrooom::vrooom_dir()),
        installed: false,
        usable: false,
        icd_path: None,
        missing: vec![format!("vrooom is Linux-only and not applicable on {os}")],
        required_libs: VROOOM_REQUIRED_LIBS.iter().map(|lib| (*lib, false)).collect(),
    }
}

/// Doctor-grade GPU detection with evidence. On Linux this prefers
/// `/dev/dri/renderD*` render nodes (stricter than the `/dev/dri` check the
/// launch path uses); `OSMINIAI_NO_GPU=1` still forces software rendering.
fn detect_hardware_gpu_evidence() -> (bool, String) {
    #[cfg(target_os = "linux")]
    {
        let no_gpu_forced = matches!(
            std::env::var("OSMINIAI_NO_GPU").ok().as_deref(),
            Some("1") | Some("true") | Some("TRUE")
        );
        let nodes = render_nodes();
        if no_gpu_forced {
            (
                false,
                "OSMINIAI_NO_GPU=1 is set; hardware GPU detection is overridden".to_string(),
            )
        } else if nodes.is_empty() {
            (
                false,
                "no render nodes found under /dev/dri (no /dev/dri/renderD*)".to_string(),
            )
        } else {
            let list = nodes
                .iter()
                .map(|node| node.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            (true, format!("render nodes found under /dev/dri: {list}"))
        }
    }
    #[cfg(windows)]
    {
        let no_gpu_forced = matches!(
            std::env::var("OSMINIAI_NO_GPU").ok().as_deref(),
            Some("1") | Some("true") | Some("TRUE")
        );
        let detected = crate::adapters::site_profiles::detect_hardware_gpu();
        if no_gpu_forced {
            (
                false,
                "OSMINIAI_NO_GPU=1 is set; hardware GPU detection is overridden".to_string(),
            )
        } else if detected {
            (
                true,
                "a hardware display adapter was reported by EnumDisplayDevices".to_string(),
            )
        } else {
            (
                false,
                "no hardware display adapter found; software rendering only".to_string(),
            )
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        (
            false,
            "hardware GPU detection is not supported on this OS".to_string(),
        )
    }
}

#[cfg(target_os = "linux")]
fn render_nodes() -> Vec<std::path::PathBuf> {
    let mut nodes = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/dev/dri") {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("renderD") {
                nodes.push(entry.path());
            }
        }
    }
    nodes.sort();
    nodes
}

/// Renders the human-readable doctor output from the JSON report so both
/// outputs always agree.
pub fn human_report(report: &Value) -> String {
    let version = report
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let graphics = report.get("graphics").cloned().unwrap_or(Value::Null);
    let str_field = |key: &str| -> String {
        graphics
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let bool_field = |key: &str| -> bool {
        graphics.get(key).and_then(Value::as_bool).unwrap_or(false)
    };
    let mut out = String::new();
    out.push_str(&format!("osminiai doctor (v{version})\n"));
    out.push_str(&format!("os: {} ({})\n", str_field("os"), str_field("arch")));
    let gpu_state = if bool_field("hardware_gpu_detected") {
        "detected"
    } else {
        "not detected"
    };
    out.push_str(&format!(
        "hardware GPU: {gpu_state} - {}\n",
        str_field("hardware_gpu_evidence")
    ));
    match graphics.get("bundled_browser").and_then(Value::as_str) {
        Some(browser) => out.push_str(&format!("bundled browser: {browser}\n")),
        None => out.push_str("bundled browser: none found\n"),
    }
    let vrooom = graphics
        .get("cpu_renderers")
        .and_then(|c| c.get("vrooom"))
        .cloned()
        .unwrap_or(Value::Null);
    let installed = vrooom.get("installed").and_then(Value::as_bool) == Some(true);
    let usable = vrooom.get("usable").and_then(Value::as_bool) == Some(true);
    out.push_str("cpu renderers:\n");
    out.push_str("  swiftshader: available\n");
    out.push_str(&format!(
        "  vrooom: installed={} usable={}\n",
        if installed { "yes" } else { "no" },
        if usable { "yes" } else { "no" }
    ));
    if let Some(path) = vrooom.get("icd_path").and_then(Value::as_str) {
        out.push_str(&format!("    icd: {path}\n"));
    }
    if let Some(missing) = vrooom.get("missing").and_then(Value::as_array) {
        for reason in missing {
            if let Some(reason) = reason.as_str() {
                out.push_str(&format!("    missing: {reason}\n"));
            }
        }
    }
    if let Some(libs) = vrooom
        .get("required_libs")
        .and_then(Value::as_object)
        .filter(|_| str_field("os") == "linux")
    {
        let mut lib_lines = Vec::new();
        for (lib, resolved) in libs {
            lib_lines.push(format!("{lib}: {}", if resolved == &Value::Bool(true) { "ok" } else { "missing" }));
        }
        if !lib_lines.is_empty() {
            out.push_str(&format!("    required libs: {}\n", lib_lines.join(", ")));
        }
    }
    out.push_str(&format!(
        "configured cpu renderer: {} (default: {})\n",
        str_field("configured_cpu_renderer"),
        str_field("default_cpu_renderer")
    ));
    out.push_str(&format!(
        "recommended cpu renderer: {}\n",
        str_field("recommended_cpu_renderer")
    ));
    out.push_str(&format!("hint: {}\n", str_field("hint")));
    if let Some(message) = report["wifi_firewall_warning"].as_str() {
        out.push_str(&format!("Warning: {message}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::vrooom::vrooom_status_from;

    fn all_libs_ok() -> std::collections::BTreeMap<&'static str, bool> {
        VROOOM_REQUIRED_LIBS.iter().map(|lib| (*lib, true)).collect()
    }

    fn no_libs() -> std::collections::BTreeMap<&'static str, bool> {
        VROOOM_REQUIRED_LIBS.iter().map(|lib| (*lib, false)).collect()
    }

    #[test]
    fn doctor_json_schema_has_documented_keys_and_types() {
        let mut inputs = GraphicsInputs::synthetic("linux", true);
        inputs.hardware_gpu_detected = false;
        inputs.hardware_gpu_evidence =
            "no render nodes found under /dev/dri (no /dev/dri/renderD*)".to_string();
        inputs.bundled_browser = Some("/opt/osminiai/osminibrowser/headless_shell".to_string());
        inputs.vrooom = vrooom_status_from(std::path::Path::new("/opt/osminiai/vrooom"), true, true, &all_libs_ok());
        let report = build_report("1.8.0", &inputs);

        assert_eq!(report.get("version").and_then(Value::as_str), Some("1.8.0"));
        let graphics = report.get("graphics").unwrap();
        assert!(graphics.is_object());
        assert_eq!(graphics.get("os").and_then(Value::as_str), Some("linux"));
        assert_eq!(graphics.get("arch").and_then(Value::as_str), Some("x86_64"));
        assert_eq!(
            graphics.get("hardware_gpu_detected").and_then(Value::as_bool),
            Some(false)
        );
        assert!(graphics
            .get("hardware_gpu_evidence")
            .and_then(Value::as_str)
            .is_some());
        assert_eq!(
            graphics.get("bundled_browser").and_then(Value::as_str),
            Some("/opt/osminiai/osminibrowser/headless_shell")
        );
        let swiftshader = graphics
            .get("cpu_renderers")
            .unwrap()
            .get("swiftshader")
            .unwrap();
        assert_eq!(
            swiftshader.get("available").and_then(Value::as_bool),
            Some(true)
        );
        let vrooom = graphics.get("cpu_renderers").unwrap().get("vrooom").unwrap();
        assert_eq!(vrooom.get("installed").and_then(Value::as_bool), Some(true));
        assert_eq!(vrooom.get("usable").and_then(Value::as_bool), Some(true));
        assert_eq!(
            vrooom.get("icd_path").and_then(Value::as_str),
            std::path::absolute("/opt/osminiai/vrooom").unwrap().join("vrooom_icd.json").to_str()
        );
        assert!(vrooom.get("missing").unwrap().is_array());
        let libs = vrooom.get("required_libs").unwrap().as_object().unwrap();
        for lib in VROOOM_REQUIRED_LIBS {
            assert_eq!(libs.get(lib), Some(&Value::Bool(true)), "{lib}");
        }
        for key in [
            "configured_cpu_renderer",
            "default_cpu_renderer",
            "recommended_cpu_renderer",
            "hint",
        ] {
            assert!(graphics.get(key).and_then(Value::as_str).is_some(), "{key}");
        }
        assert_eq!(
            graphics.get("default_cpu_renderer").and_then(Value::as_str),
            Some("auto")
        );
        assert!(graphics
            .get("hint")
            .and_then(Value::as_str)
            .unwrap()
            .contains("--cpu-renderer vrooom"));
    }

    #[test]
    fn doctor_recommendation_rule_and_configured_value() {
        // CPU-only Linux with a usable ICD -> vrooom.
        let mut inputs = GraphicsInputs::synthetic("linux", true);
        inputs.hardware_gpu_detected = false;
        assert_eq!(recommended_cpu_renderer_str(&inputs), "vrooom");

        // Hardware GPU present -> swiftshader.
        inputs.hardware_gpu_detected = true;
        assert_eq!(recommended_cpu_renderer_str(&inputs), "swiftshader");

        // No hardware GPU but ICD not usable -> swiftshader.
        inputs.hardware_gpu_detected = false;
        inputs.vrooom = vrooom_status_from(
            std::path::Path::new("/opt/osminiai/vrooom"),
            true,
            false,
            &no_libs(),
        );
        assert_eq!(recommended_cpu_renderer_str(&inputs), "swiftshader");

        // Non-Linux -> swiftshader regardless, and vrooom reports not applicable.
        let mut windows = GraphicsInputs::synthetic("windows", false);
        windows.vrooom = not_applicable_vrooom_status("windows");
        assert_eq!(recommended_cpu_renderer_str(&windows), "swiftshader");
        let report = graphics_report(&windows);
        let vrooom = report.get("cpu_renderers").unwrap().get("vrooom").unwrap();
        assert_eq!(vrooom.get("installed").and_then(Value::as_bool), Some(false));
        assert_eq!(vrooom.get("usable").and_then(Value::as_bool), Some(false));
        assert_eq!(vrooom.get("icd_path"), Some(&Value::Null));
        let missing = vrooom.get("missing").unwrap().as_array().unwrap();
        assert!(missing
            .iter()
            .any(|reason| reason.as_str().unwrap().contains("not applicable on windows")));

        // Configured value follows the env-or-default rule.
        assert_eq!(configured_cpu_renderer_str(CpuRendererChoice::Default), "auto");
        assert_eq!(
            configured_cpu_renderer_str(CpuRendererChoice::SwiftShader),
            "swiftshader"
        );
        assert_eq!(
            configured_cpu_renderer_str(CpuRendererChoice::Vrooom),
            "vrooom"
        );
        assert_eq!(configured_cpu_renderer_str(CpuRendererChoice::Auto), "auto");
        let mut configured = GraphicsInputs::synthetic("linux", true);
        configured.configured = CpuRendererChoice::Vrooom;
        let report = graphics_report(&configured);
        assert_eq!(
            report.get("configured_cpu_renderer").and_then(Value::as_str),
            Some("vrooom")
        );
    }

    #[test]
    fn windows_report_omits_linux_libraries() {
        let mut inputs = GraphicsInputs::synthetic("windows", false);
        inputs.vrooom = not_applicable_vrooom_status("windows");
        let text = human_report(&build_report("1.9.21", &inputs));
        assert!(text.contains("not applicable on windows"));
        assert!(!text.contains("required libs:"));
        assert!(!text.contains(".so."));
    }

    #[test]
    fn human_report_renders_key_lines() {
        let mut inputs = GraphicsInputs::synthetic("linux", true);
        inputs.hardware_gpu_detected = false;
        inputs.vrooom = vrooom_status_from(
            std::path::Path::new("/opt/osminiai/vrooom"),
            true,
            true,
            &all_libs_ok(),
        );
        let report = build_report("1.8.0", &inputs);
        let text = human_report(&report);
        assert!(text.contains("osminiai doctor (v1.8.0)"));
        assert!(text.contains("os: linux (x86_64)"));
        assert!(text.contains("hardware GPU: not detected"));
        assert!(text.contains("bundled browser: none found"));
        assert!(text.contains("swiftshader: available"));
        assert!(text.contains("vrooom: installed=yes usable=yes"));
        assert!(text.contains("recommended cpu renderer: vrooom"));
        assert!(text.contains("libwayland-client.so.0: ok"));
        assert!(text.contains("configured cpu renderer: auto (default: auto)"));
        assert!(text.contains("hint: On Linux, auto uses VROOOM"));
    }
}
