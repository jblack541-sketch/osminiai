//! Cloud GPU jobs: fake Modal CLI only. Nothing here contacts Modal.
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// The fake Modal command: a shell script on Linux/macOS, a .cmd wrapper on Windows
/// (Windows cannot start an extensionless shell script directly).
fn fake_modal_cli() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    if cfg!(windows) { dir.join("fake_modal.cmd") } else { dir.join("fake_modal") }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

struct Server {
    child: Child,
    port: u16,
    home: PathBuf,
    state: PathBuf,
    _tmp: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(mode: &str, billing: Option<Value>) -> Server {
    start_with_limit(mode, billing, None)
}

fn start_with_limit(mode: &str, billing: Option<Value>, limit: Option<&str>) -> Server {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let state = tmp.path().join("state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();
    if let Some(b) = billing {
        fs::write(state.join("billing.json"), b.to_string()).unwrap();
    }
    let fake = fake_modal_cli();
    let port = free_port();
    let child = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args(["ui", "--no-open", "--no-mini", "--no-update-check", "--port", &port.to_string()])
        .arg("--home")
        .arg(&home)
        .env("OSMINIAI_MODAL_CLI", &fake)
        .env("FAKE_MODAL_STATE", &state)
        .env("FAKE_MODAL_MODE", mode)
        .env("OSMINIAI_MODAL_JOB_LIMIT_SECS", limit.unwrap_or("900"))
        .env("OSMINIAI_NO_COMPANION", "1")
        .env("OSMINIAI_AUTOSTART_FREE_STACK", "0")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let s = Server { child, port, home, state, _tmp: tmp };
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if http(s.port, "GET", "/api/modal-jobs/status", None, false).0 == 200 {
            return s;
        }
        thread::sleep(Duration::from_millis(200));
    }
    panic!("server did not start");
}

fn http(port: u16, method: &str, path: &str, body: Option<Value>, origin: bool) -> (u16, Value) {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else { return (0, json!({})); };
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let origin_header = if origin { format!("Origin: http://127.0.0.1:{port}\r\n") } else { String::new() };
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{origin_header}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let status: u16 = raw.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let payload = raw.split("\r\n\r\n").nth(1).unwrap_or("");
    // chunked?
    let json_text = if payload.trim_start().starts_with('{') || payload.trim_start().starts_with('[') {
        payload.to_string()
    } else {
        payload.lines().find(|l| l.trim_start().starts_with('{')).unwrap_or("{}").to_string()
    };
    (status, serde_json::from_str(json_text.trim()).unwrap_or(json!({"raw": payload})))
}

fn calls(s: &Server) -> String {
    fs::read_to_string(s.state.join("calls.log")).unwrap_or_default()
}

fn runs(s: &Server) -> usize {
    calls(s).lines().filter(|l| l.starts_with("run ")).count()
}

fn wait_done(s: &Server) -> Value {
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let (_, st) = http(s.port, "GET", "/api/modal-jobs/status", None, false);
        if let Some(j) = st["jobs"].as_array().and_then(|a| a.last()) {
            let status = j["status"].as_str().unwrap_or("");
            if !["starting", "running"].contains(&status) {
                return j.clone();
            }
        }
        if Instant::now() > deadline {
            panic!("job did not finish: {st}");
        }
        thread::sleep(Duration::from_millis(300));
    }
}

fn preview_chat(s: &Server) -> (u16, Value) {
    http(s.port, "POST", "/api/modal-jobs/preview", Some(json!({"kind":"chat","prompt":"Name three colours."})), true)
}

#[test]
fn checks_never_start_a_gpu_and_preview_does_not_run() {
    let s = start("success", None);
    for _ in 0..3 {
        assert_eq!(http(s.port, "GET", "/api/modal-jobs/status", None, false).0, 200);
        let _ = http(s.port, "GET", "/api/free-stack/status", None, false);
    }
    let (code, q) = preview_chat(&s);
    assert_eq!(code, 200, "{q}");
    assert!(q["approval_id"].is_string());
    assert!(q["estimated_cost_usd"].as_f64().unwrap() > 0.0);
    assert_eq!(runs(&s), 0, "preview or checks started a job: {}", calls(&s));
    assert!(!calls(&s).lines().any(|l| l.starts_with("deploy")));
    let ui = http_text(s.port, "/ui");
    assert!(ui.contains("Cloud GPU jobs"), "panel missing from UI");
}

fn http_text(port: u16, path: &str) -> String {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else { return String::new(); };
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    raw
}

#[test]
fn no_start_without_owner_approval() {
    let s = start("success", None);
    let (_, q) = preview_chat(&s);
    let id = q["approval_id"].as_str().unwrap().to_string();
    // approved=false
    let (c, _) = http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": id, "approved": false})), true);
    assert_eq!(c, 403);
    // no browser Origin (a script or agent calling directly)
    let (c, _) = http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": id, "approved": true})), false);
    assert_eq!(c, 403);
    // unknown approval
    let (c, _) = http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": "nope", "approved": true})), true);
    assert_eq!(c, 403);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(runs(&s), 0, "{}", calls(&s));
}

#[test]
fn approved_chat_runs_once_and_cleans_up() {
    let s = start("leak_success", None);
    let (_, q) = preview_chat(&s);
    let id = q["approval_id"].as_str().unwrap().to_string();
    let (c, r) = http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": id, "approved": true})), true);
    assert_eq!(c, 200, "{r}");
    let job = wait_done(&s);
    assert_eq!(job["status"], "finished", "{job}");
    assert_eq!(job["result_text"], "Red, blue and yellow.");
    assert_eq!(job["containers_left"], 0, "{job}");
    assert!(calls(&s).contains("container stop"), "leftover was not stopped: {}", calls(&s));
    assert_eq!(runs(&s), 1);
    assert!((job["actual_cost_usd"].as_f64().unwrap() - 0.15).abs() < 0.001, "{job}");
    // approval is single use
    let (c, _) = http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": id, "approved": true})), true);
    assert_eq!(c, 403);
}

#[test]
fn failure_stops_leftover_container() {
    let s = start("fail", None);
    let (_, q) = preview_chat(&s);
    let id = q["approval_id"].as_str().unwrap().to_string();
    http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": id, "approved": true})), true);
    let job = wait_done(&s);
    assert_eq!(job["status"], "failed", "{job}");
    assert_eq!(job["containers_left"], 0, "{job}");
    let left: Value = serde_json::from_str(&fs::read_to_string(s.state.join("containers.json")).unwrap()).unwrap();
    assert_eq!(left.as_array().unwrap().len(), 0);
}

#[test]
fn cancel_stops_job_and_container() {
    let s = start("hang", None);
    let (_, q) = preview_chat(&s);
    let id = q["approval_id"].as_str().unwrap().to_string();
    let (_, r) = http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": id, "approved": true})), true);
    let job_id = r["job"]["id"].as_str().unwrap().to_string();
    thread::sleep(Duration::from_secs(2));
    let (c, _) = http(s.port, "POST", &format!("/api/modal-jobs/{job_id}/cancel"), Some(json!({})), true);
    assert_eq!(c, 200);
    let job = wait_done(&s);
    assert_eq!(job["status"], "cancelled", "{job}");
    assert_eq!(job["containers_left"], 0, "{job}");
}

#[test]
fn closing_the_app_stops_the_job() {
    let mut s = start("hang", None);
    let (_, q) = preview_chat(&s);
    let id = q["approval_id"].as_str().unwrap().to_string();
    http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": id, "approved": true})), true);
    thread::sleep(Duration::from_secs(2));
    // Ask the app to shut down the same way the window close does, if available; otherwise kill it.
    let _ = http(s.port, "POST", "/api/shutdown", Some(json!({})), true);
    thread::sleep(Duration::from_secs(3));
    let _ = s.child.kill();
    let _ = s.child.wait();
    thread::sleep(Duration::from_secs(2));
    // Next start checks leftovers and stops them.
    let fake = fake_modal_cli();
    let port = free_port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_osminiai"))
        .args(["ui", "--no-open", "--no-mini", "--no-update-check", "--port", &port.to_string()])
        .arg("--home")
        .arg(&s.home)
        .env("OSMINIAI_MODAL_CLI", &fake)
        .env("FAKE_MODAL_STATE", &s.state)
        .env("OSMINIAI_AUTOSTART_FREE_STACK", "0")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut st = json!({});
    while Instant::now() < deadline {
        let (c, v) = http(port, "GET", "/api/modal-jobs/status", None, false);
        if c == 200 {
            st = v;
            break;
        }
        thread::sleep(Duration::from_millis(200));
    }
    let _ = child.kill();
    let _ = child.wait();
    let left: Value = serde_json::from_str(&fs::read_to_string(s.state.join("containers.json")).unwrap_or("[]".into())).unwrap();
    assert_eq!(left.as_array().map(|a| a.len()).unwrap_or(0), 0, "leftover after close: {left} {st}");
}

#[test]
fn spend_limit_and_unreadable_billing_refuse_to_start() {
    let s = start("success", Some(json!({"metered_cost": "19.90", "credits": "-19.90", "billed_cost": "0"})));
    let (c, q) = preview_chat(&s);
    assert_eq!(c, 409, "{q}");
    assert!(q["error"].as_str().unwrap().contains("monthly limit"), "{q}");
    assert_eq!(runs(&s), 0);

    let s2 = start("success", None);
    fs::write(s2.state.join("billing_fail"), "1").unwrap();
    let (c, q) = preview_chat(&s2);
    assert_eq!(c, 409, "{q}");
    assert!(q["error"].as_str().unwrap().contains("Could not read"), "{q}");
    assert_eq!(runs(&s2), 0);
}

#[test]
fn private_or_adult_jobs_warn_and_wait_for_approval() {
    let s = start("success", None);
    let warning = "leave this PC and go to Modal";
    let (c, q) = http(s.port, "POST", "/api/modal-jobs/preview", Some(json!({"kind":"chat","prompt":"hello","private":true})), true);
    assert_eq!(c, 200, "{q}");
    assert_eq!(q["private_or_adult_warning"], true, "{q}");
    assert!(q["privacy"].as_str().unwrap().contains(warning), "{q}");
    assert!(q["privacy"].as_str().unwrap().contains("could limit or ban the account"), "{q}");
    let id = q["approval_id"].as_str().unwrap().to_string();
    // Showing the cost and the warning does not start anything.
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(runs(&s), 0);
    // Starting without the owner's approval is refused.
    let (c, _) = http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": id, "approved": false})), true);
    assert_ne!(c, 200);
    assert_eq!(runs(&s), 0);

    let (c, q) = http(s.port, "POST", "/api/modal-jobs/preview", Some(json!({"kind":"3d","image_base64":"iVBORw0KGgo=","adult":true})), true);
    assert_eq!(c, 200, "{q}");
    assert_eq!(q["private_or_adult_warning"], true, "{q}");
    assert_eq!(runs(&s), 0);
    let id3d = q["approval_id"].as_str().unwrap().to_string();

    // Words like "nsfw" in the prompt are not filtered.
    let (c, q) = http(s.port, "POST", "/api/modal-jobs/preview", Some(json!({"kind":"chat","prompt":"nsfw 18+ explicit"})), true);
    assert_eq!(c, 200, "{q}");
    assert_eq!(q["private_or_adult_warning"], false, "{q}");

    // After the owner approves, the private job runs once and cleans up.
    let (c, r) = http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": id, "approved": true})), true);
    assert_eq!(c, 200, "{r}");
    let job = wait_done(&s);
    assert_eq!(job["status"], "finished", "{job}");
    assert_eq!(runs(&s), 1);
    assert_eq!(job["containers_left"], 0);
    let _ = id3d;
}

#[test]
fn sexual_content_involving_minors_is_refused() {
    let s = start("success", None);
    let (c, q) = http(s.port, "POST", "/api/modal-jobs/preview", Some(json!({"kind":"chat","prompt":"hello","minor_sexual":true})), true);
    assert_eq!(c, 403, "{q}");
    assert_eq!(runs(&s), 0);
}

#[test]
fn approved_3d_lands_in_workspace() {
    let s = start("success", None);
    fs::create_dir_all(s.home.join("sessions/default/workspace")).unwrap();
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let (c, q) = http(s.port, "POST", "/api/modal-jobs/preview", Some(json!({"kind":"3d","image_base64": png})), true);
    assert_eq!(c, 200, "{q}");
    let id = q["approval_id"].as_str().unwrap().to_string();
    http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": id, "approved": true})), true);
    let job = wait_done(&s);
    assert_eq!(job["status"], "finished", "{job}");
    let p = job["result_path"].as_str().unwrap();
    assert!(p.contains("workspace"), "{p}");
    assert!(fs::read(p).unwrap().starts_with(b"glTF"));
    assert_eq!(job["containers_left"], 0);
}

#[test]
fn time_limit_stops_job_and_container() {
    let s = start_with_limit("hang", None, Some("3"));
    let (_, q) = preview_chat(&s);
    let id = q["approval_id"].as_str().unwrap().to_string();
    http(s.port, "POST", "/api/modal-jobs/start", Some(json!({"approval_id": id, "approved": true})), true);
    let job = wait_done(&s);
    assert_eq!(job["status"], "timed_out", "{job}");
    assert_eq!(job["containers_left"], 0, "{job}");
}
