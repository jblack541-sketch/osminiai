use crate::config::{Capabilities, KernelConfig};
use crate::error::Result;
use crate::kernel::Kernel;
use crate::wasm::{demo_add_wat, demo_hello_wat};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::{self, Write};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct DemoReport {
    pub boot_ms: u64,
    pub boot_us: u64,
    pub vfs_write_us: u128,
    pub snapshot_us: u128,
    pub rollback_us: u128,
    pub wasm_add_us: u128,
    pub wasm_hello_us: u128,
    pub scheduler_ms: u128,
    pub memory_us: u128,
}

pub async fn run_demo(kernel: &Kernel, interactive: bool) -> Result<DemoReport> {
    println!("OSminiAI v1 demo");
    println!("================");
    if interactive {
        print!("Press Enter to start the automated micro-benchmark...");
        let _ = io::stdout().flush();
        let mut buf = String::new();
        let _ = io::stdin().read_line(&mut buf);
    }

    let boot_ms = kernel.boot_ms();
    let boot_us = kernel.boot_us();
    println!("boot: {boot_us} µs ({boot_ms} ms)");

    let session = "demo";
    kernel.ensure_session(session, Capabilities::all())?;

    let t = Instant::now();
    kernel.vfs_write(session, "notes/hello.txt", b"hello agents")?;
    kernel.vfs_append(session, "notes/hello.txt", b"\nsecond line")?;
    let vfs_write_us = t.elapsed().as_micros();
    let content =
        String::from_utf8_lossy(&kernel.vfs_read(session, "notes/hello.txt")?).into_owned();
    println!("vfs write+append: {vfs_write_us} µs  content={content:?}");

    let t = Instant::now();
    let snap = kernel.snapshot_create(session, Some("before-edit"))?;
    let snapshot_us = t.elapsed().as_micros();
    println!(
        "snapshot '{}' : {snapshot_us} µs  files={} bytes={}",
        snap.id, snap.file_count, snap.total_bytes
    );

    kernel.vfs_write(session, "notes/hello.txt", b"mutated")?;
    kernel.vfs_write(session, "notes/tmp.txt", b"scratch")?;
    let diff = kernel.snapshot_diff(session, &snap.id, "WORKSPACE")?;
    println!("snapshot diff entries: {}", diff.len());

    let t = Instant::now();
    kernel.snapshot_rollback(session, &snap.id)?;
    let rollback_us = t.elapsed().as_micros();
    let restored =
        String::from_utf8_lossy(&kernel.vfs_read(session, "notes/hello.txt")?).into_owned();
    println!("rollback: {rollback_us} µs  restored={restored:?}");

    let t = Instant::now();
    let add = kernel.wasm_run(
        session,
        demo_add_wat().as_bytes(),
        &[],
        &[],
        Some("add"),
        &[19, 23],
        Some(1_000_000),
        Some(1_000),
    )?;
    let wasm_add_us = t.elapsed().as_micros();
    println!(
        "wasm add(19,23): {wasm_add_us} µs  result={:?} fuel={}",
        add.result, add.fuel_consumed
    );

    let t = Instant::now();
    let hello = kernel.wasm_run(
        session,
        demo_hello_wat().as_bytes(),
        &[],
        &[],
        None,
        &[],
        Some(1_000_000),
        Some(1_000),
    )?;
    let wasm_hello_us = t.elapsed().as_micros();
    println!(
        "wasm wasi hello: {wasm_hello_us} µs  stdout={:?}",
        hello.stdout.trim()
    );

    kernel.create_session(Some("agent-a"), "agent-a", Capabilities::all())?;
    kernel.create_session(Some("agent-b"), "agent-b", Capabilities::all())?;
    let mut rx = kernel.subscribe();

    let t = Instant::now();
    let t1 = kernel.task_submit(
        "agent-a",
        "write-plan",
        5,
        vec![],
        json!({"kind":"vfs_write","path":"plan.txt","content":"from agent-a"}),
    )?;
    let t2 = kernel.task_submit(
        "agent-b",
        "store-plan",
        4,
        vec![t1.id.clone()],
        json!({"kind":"memory_set","namespace":"coord","key":"plan","value":{"owner":"agent-b"}}),
    )?;
    let t3 = kernel.task_submit(
        "agent-a",
        "low",
        1,
        vec![],
        json!({"kind":"echo","msg":"low-priority"}),
    )?;
    kernel.wait_task(&t1.id, 3_000).await?;
    kernel.wait_task(&t2.id, 3_000).await?;
    kernel.wait_task(&t3.id, 3_000).await?;
    let scheduler_ms = t.elapsed().as_millis();
    println!("scheduler 3 tasks (deps+priority): {scheduler_ms} ms");

    let t = Instant::now();
    kernel.memory_set(
        "agent-a",
        "coord",
        "status",
        json!({"ready": true}),
        vec!["demo".into()],
        None,
    )?;
    kernel.publish("agent-a", "coord.ready", json!({"from":"agent-a"}))?;
    let mem = kernel.memory_get("agent-b", "coord", "status")?;
    let memory_us = t.elapsed().as_micros();
    println!("shared memory set/get: {memory_us} µs  value={}", mem.value);

    if let Ok(Ok(event)) =
        tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
    {
        println!(
            "pubsub event: topic={} payload={}",
            event.topic, event.payload
        );
    }

    let native = kernel
        .native_run(session, "hostname", &[], Some(2_000))
        .await?;
    println!("native hostname: {}", native.stdout.trim());

    let report = DemoReport {
        boot_ms,
        boot_us,
        vfs_write_us,
        snapshot_us,
        rollback_us,
        wasm_add_us,
        wasm_hello_us,
        scheduler_ms,
        memory_us,
    };
    print_report(&report);
    Ok(report)
}

pub fn print_report(report: &DemoReport) {
    println!();
    println!("Measured performance");
    println!("--------------------");
    println!("boot_us={}", report.boot_us);
    println!("boot_ms={}", report.boot_ms);
    println!("vfs_write_us={}", report.vfs_write_us);
    println!("snapshot_us={}", report.snapshot_us);
    println!("rollback_us={}", report.rollback_us);
    println!("wasm_add_us={}", report.wasm_add_us);
    println!("wasm_hello_us={}", report.wasm_hello_us);
    println!("scheduler_ms={}", report.scheduler_ms);
    println!("memory_us={}", report.memory_us);
}

pub fn demo_config(home: std::path::PathBuf) -> KernelConfig {
    let mut cfg = KernelConfig::new(home);
    cfg.memory_only = true;
    cfg.workers = 4;
    cfg
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardDemoReport {
    pub session: String,
    pub snapshot_id: String,
    pub snapshot_name: String,
    pub restored: String,
    pub wasm_result: Option<String>,
    pub task_id: String,
    pub steps: Vec<String>,
}

/// Watchable demo used by the local dashboard. Creates files, snapshots,
/// mutates, rolls back, and runs a sandboxed Wasm task in `session`.
pub async fn run_dashboard_demo(
    kernel: &Kernel,
    session: &str,
    pace_ms: u64,
) -> Result<DashboardDemoReport> {
    kernel.ensure_session(session, Capabilities::all())?;
    let mut steps = Vec::new();
    let pace = |label: &str, steps: &mut Vec<String>| {
        steps.push(label.to_string());
        kernel.record(
            "demo",
            Some(session),
            label.to_string(),
            json!({ "step": label }),
        );
    };

    pace("Creating starter files in the workspace", &mut steps);
    kernel.vfs_write(session, "welcome.txt", b"Hello from OSminiAI")?;
    kernel.vfs_write(
        session,
        "notes/todo.txt",
        b"1. Watch the live activity feed\n2. Try rollback\n",
    )?;
    pause(pace_ms).await;

    pace("Saving a snapshot named before-edit", &mut steps);
    let snap = kernel.snapshot_create(session, Some("before-edit"))?;
    pause(pace_ms).await;

    pace(
        "Making a messy edit so undo has something to restore",
        &mut steps,
    );
    kernel.vfs_write(session, "welcome.txt", b"this edit should disappear")?;
    kernel.vfs_write(session, "scratch.txt", b"temporary")?;
    pause(pace_ms).await;

    let diff = kernel.snapshot_diff(session, &snap.id, "WORKSPACE")?;
    pace(
        &format!(
            "Snapshot differs from the workspace in {} place(s)",
            diff.len()
        ),
        &mut steps,
    );
    pause(pace_ms).await;

    pace("Rolling the workspace back to before-edit", &mut steps);
    kernel.snapshot_rollback(session, &snap.id)?;
    let restored = String::from_utf8_lossy(&kernel.vfs_read(session, "welcome.txt")?).into_owned();
    pause(pace_ms).await;

    pace("Running a sandboxed Wasm add(19, 23) task", &mut steps);
    let add = kernel.wasm_run(
        session,
        demo_add_wat().as_bytes(),
        &[],
        &[],
        Some("add"),
        &[19, 23],
        Some(1_000_000),
        Some(1_000),
    )?;
    pause(pace_ms).await;

    pace(
        "Sharing a short status note with other assistants",
        &mut steps,
    );
    kernel.memory_set(
        session,
        "dashboard",
        "demo",
        json!({"ready": true, "wasm": add.result}),
        vec!["demo".into()],
        None,
    )?;
    kernel.publish(
        session,
        "dashboard.demo",
        json!({"ok": true, "session": session}),
    )?;

    let task = kernel.task_submit(
        session,
        "demo-echo",
        5,
        vec![],
        json!({"kind": "echo", "msg": "dashboard demo"}),
    )?;
    kernel.wait_task(&task.id, 3_000).await?;
    pace("Quick demo finished", &mut steps);

    Ok(DashboardDemoReport {
        session: session.to_string(),
        snapshot_id: snap.id,
        snapshot_name: snap.name,
        restored,
        wasm_result: add.result,
        task_id: task.id,
        steps,
    })
}

async fn pause(pace_ms: u64) {
    if pace_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(pace_ms)).await;
    }
}
