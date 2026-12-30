use osminiai::bench::{compare, percentile, render_markdown, BenchReport, HostInfo};
use serde_json::Value;
use std::process::Command;
use tempfile::tempdir;

#[test]
fn percentile_and_comparison_math() {
    let samples = [10, 20, 30, 40, 50];
    assert_eq!(percentile(&samples, 50.0), Some(30));
    let candidate = osminiai::bench::SampleStats {
        name: "cand".into(),
        unit: "microseconds".into(),
        samples: 1,
        median_us: Some(50),
        p95_us: Some(50),
        min_us: Some(50),
        max_us: Some(50),
        available: true,
        note: None,
    };
    let baseline = osminiai::bench::SampleStats {
        name: "base".into(),
        unit: "microseconds".into(),
        samples: 1,
        median_us: Some(200),
        p95_us: Some(200),
        min_us: Some(200),
        max_us: Some(200),
        available: true,
        note: None,
    };
    let row = compare("startup", &candidate, &baseline);
    assert_eq!(row.speedup, Some(4.0));
    assert_eq!(row.pct_faster, Some(75.0));
}

#[test]
fn markdown_includes_speedup_columns() {
    let report = BenchReport {
        generated_unix_ms: 1,
        binary: "osminiai".into(),
        profile_hint: "release".into(),
        quick: true,
        host: HostInfo {
            os: "linux".into(),
            arch: "x86_64".into(),
            cpu_model: "test-cpu".into(),
            cpu_count: 2,
            memory_mib: 2048,
            hostname: "host".into(),
            kernel: "test".into(),
            docker: "N/A".into(),
            git: "git version test".into(),
            python: "Python test".into(),
            chrome: "N/A".into(),
        },
        measurements: vec![],
        comparisons: vec![],
        density: vec![],
        markdown: String::new(),
    };
    let md = render_markdown(&report);
    assert!(md.contains("Speedup"));
    assert!(md.contains("% faster"));
    assert!(md.contains("% time saved"));
    assert!(md.contains("test-cpu"));
}

#[test]
fn cli_bench_quick_json() {
    let dir = tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args([
            "--home",
            dir.path().to_str().unwrap(),
            "bench",
            "--json",
            "--quick",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report["markdown"].as_str().unwrap().contains("Speedup"));
    assert!(report["comparisons"].as_array().unwrap().len() >= 6);
    assert!(report["markdown"]
        .as_str()
        .unwrap()
        .contains("Methodology notes"));
    assert!(!report["density"].as_array().unwrap().is_empty());
    let docker = report["measurements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "docker_alpine_true")
        .unwrap();
    if docker["available"] == false {
        let note = docker["note"].as_str().unwrap().to_ascii_lowercase();
        assert!(note.contains("docker") || note.contains("podman") || note.contains("alpine"), "unexpected note: {note}");
    }
}
