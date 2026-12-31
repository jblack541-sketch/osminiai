use osminiai::adapters::discover::{AdapterFileConfig, AdapterPolicy, CustomAdapterConfig};
use osminiai::config::{Capabilities, KernelConfig};
use osminiai::mcp::McpServer;
use osminiai::Kernel;
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

fn write_stub(dir: &Path, name: &str, body: &str) -> PathBuf {
    #[cfg(windows)]
    let path = dir.join(format!("{name}.cmd"));
    #[cfg(not(windows))]
    let path = dir.join(name);
    #[cfg(windows)]
    let body = body.replace("\r\n", "\n").replace('\n', "\r\n");
    fs::write(&path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).unwrap();
    }
    path
}

fn blender_stub() -> &'static str {
    if cfg!(windows) {
        r#"@echo off
if "%~1"=="--version" (
  echo Blender 5.3.1
  exit /b 0
)
setlocal EnableExtensions DisableDelayedExpansion
set "OUT="
set "PREV="
set "AFTER="
set "LAST="
:loop
if "%~1"=="" goto done
if "%PREV%"=="-o" set "OUT=%~1"
if "%PREV%"=="--" set "AFTER=1"
if defined AFTER set "LAST=%~1"
set "PREV=%~1"
shift
goto loop
:done
if defined OUT (
<nul set /p "RENDER=blender-bytes"> "%OUT%"
)
if defined LAST (
<nul set /p "PYTHON=blender-python"> "%LAST%"
)
endlocal
exit /b 0
"#
    } else {
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo 'Blender 5.3.1'
  exit 0
fi
out=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "-o" ]; then
    out="$arg"
  fi
  prev="$arg"
done
if [ -n "$out" ]; then
  mkdir -p "$(dirname "$out")"
  printf 'blender-bytes' > "$out"
fi
# python mode: last arg after -- is treated as output if present
seen_sep=0
last=""
for arg in "$@"; do
  if [ "$seen_sep" = 1 ]; then
    last="$arg"
  fi
  if [ "$arg" = "--" ]; then
    seen_sep=1
  fi
done
if [ -n "$last" ]; then
  printf 'blender-python' > "$last"
fi
exit 0
"#
    }
}

fn custom_stub() -> &'static str {
    if cfg!(windows) {
        r#"@echo off
if "%~1"=="-version" (
  echo ffmpeg version test
  exit /b 0
)
if exist in.txt copy /y in.txt out.txt >nul
echo custom-ok
exit /b 0
"#
    } else {
        r#"#!/bin/sh
if [ "$1" = "-version" ]; then
  echo 'ffmpeg version test'
  exit 0
fi
if [ -f in.txt ]; then
  cp in.txt out.txt
fi
echo custom-ok
exit 0
"#
    }
}

fn sleeper_stub() -> &'static str {
    if cfg!(windows) {
        "@echo off\r\nping -n 6 127.0.0.1 >nul\r\n"
    } else {
        "#!/bin/sh\nsleep 5\n"
    }
}

async fn boot_with_stubs() -> (tempfile::TempDir, Kernel, PathBuf, PathBuf) {
    let dir = tempdir().unwrap();
    let stubs = dir.path().join("stubs");
    fs::create_dir_all(&stubs).unwrap();
    let chrome = write_python_stub(&stubs, "google-chrome", interactive_browser_stub());
    let blender = write_stub(&stubs, "blender", blender_stub());
    let custom = write_stub(&stubs, "ffmpeg-stub", custom_stub());
    let sleeper = write_stub(&stubs, "sleepy-chrome", sleeper_stub());

    let mut cfg = KernelConfig::new(dir.path().join("home"));
    cfg.memory_only = true;
    let kernel = Kernel::boot(cfg).await.unwrap();

    let mut overrides = HashMap::new();
    overrides.insert("browser".into(), chrome.display().to_string());
    overrides.insert("blender".into(), blender.display().to_string());
    overrides.insert("ffmpeg".into(), custom.display().to_string());
    let file_cfg = AdapterFileConfig {
        overrides,
        custom: vec![CustomAdapterConfig {
            name: "ffmpeg".into(),
            binary: custom.display().to_string(),
            candidates: vec![],
            allowed_flags: vec!["-y".into(), "-i".into()],
            timeout_ms: Some(5_000),
        }],
        extra_paths: vec![stubs.display().to_string()],
        ..Default::default()
    };
    kernel.set_adapter_config(file_cfg);
    let hanging = stubs.join(if cfg!(windows) {
        "hanging-chrome.cmd"
    } else {
        "hanging-chrome"
    });
    (dir, kernel, sleeper, hanging)
}

#[tokio::test]
async fn discovery_reports_stub_binaries() {
    let (_dir, kernel, _, _) = boot_with_stubs().await;
    let list = kernel.adapters_list();
    let browser = list.iter().find(|a| a.id == "browser").unwrap();
    let blender = list.iter().find(|a| a.id == "blender").unwrap();
    let custom = list.iter().find(|a| a.id == "custom:ffmpeg").unwrap();
    assert!(browser.available, "{browser:?}");
    assert!(blender.available, "{blender:?}");
    assert!(custom.available, "{custom:?}");
}

#[tokio::test]
async fn browser_dump_screenshot_pdf_stage_outputs() {
    let (_dir, kernel, _, _) = boot_with_stubs().await;
    kernel
        .vfs_write("default", "page.html", b"<html><body>hi</body></html>")
        .unwrap();

    let dump = kernel
        .adapter_run(
            "default",
            "headless_browser_dump_dom",
            json!({"html_path":"page.html","output":"dom.html"}),
        )
        .await
        .unwrap();
    assert!(dump.stdout.contains("navigated") || dump.stdout.contains("<html"));
    let saved = String::from_utf8(kernel.vfs_read("default", "dom.html").unwrap()).unwrap();
    assert!(saved.contains("navigated") || saved.contains("<html"));

    let shot = kernel
        .adapter_run(
            "default",
            "headless_browser_screenshot",
            json!({"url":"https://example.com","output":"shot.png","snapshot":true}),
        )
        .await
        .unwrap();
    assert_eq!(shot.outputs, vec!["shot.png".to_string()]);
    assert_eq!(
        kernel.vfs_read("default", "shot.png").unwrap(),
        b"png-bytes"
    );
    assert!(shot.snapshot_id.is_some());

    kernel
        .adapter_run(
            "default",
            "headless_browser_pdf",
            json!({"url":"https://example.com","output":"page.pdf"}),
        )
        .await
        .unwrap();
    assert_eq!(
        kernel.vfs_read("default", "page.pdf").unwrap(),
        b"pdf-bytes"
    );
}

#[tokio::test]
async fn blender_render_and_python_import_outputs() {
    let (_dir, kernel, _, _) = boot_with_stubs().await;
    kernel
        .vfs_write("default", "scene.blend", b"blend")
        .unwrap();
    kernel.vfs_write("default", "tool.py", b"print(1)").unwrap();

    let render = kernel
        .adapter_run(
            "default",
            "headless_blender_render",
            json!({"scene":"scene.blend","output":"frame.png","frame":1}),
        )
        .await
        .unwrap();
    assert!(render.args.iter().any(|a| a == "-b"));
    assert_eq!(
        kernel.vfs_read("default", "frame.png").unwrap(),
        b"blender-bytes"
    );

    kernel
        .adapter_run(
            "default",
            "headless_blender_python",
            json!({"script":"tool.py","scene":"scene.blend","output":"py.out","args":["py.out"]}),
        )
        .await
        .unwrap();
    assert_eq!(
        kernel.vfs_read("default", "py.out").unwrap(),
        b"blender-python"
    );
}

#[tokio::test]
async fn custom_adapter_stages_inputs_and_enforces_flags() {
    let (_dir, kernel, _, _) = boot_with_stubs().await;
    kernel.vfs_write("default", "in.txt", b"payload").unwrap();
    let result = kernel
        .adapter_run(
            "default",
            "headless_custom_run",
            json!({
                "name":"ffmpeg",
                "args":["-y","-i","in.txt","out.txt"],
                "inputs":["in.txt"],
                "outputs":["out.txt"]
            }),
        )
        .await
        .unwrap();
    assert!(result.stdout.contains("custom-ok"));
    assert_eq!(kernel.vfs_read("default", "out.txt").unwrap(), b"payload");

    let denied = kernel
        .adapter_run(
            "default",
            "headless_custom_run",
            json!({"name":"ffmpeg","args":["-evil"]}),
        )
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("not allowed"));
}

#[tokio::test]
async fn adapter_policy_and_capabilities() {
    let (_dir, kernel, _, _) = boot_with_stubs().await;
    kernel
        .create_session(Some("ro"), "reader", Capabilities::read_only())
        .unwrap();
    let err = kernel
        .adapter_run(
            "ro",
            "headless_browser_screenshot",
            json!({"url":"https://example.com","output":"x.png"}),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("capability") || err.to_string().contains("permission"));

    let policy = AdapterPolicy {
        allow_browser: false,
        ..AdapterPolicy::default()
    };
    kernel.set_adapter_policy(policy);
    let err = kernel
        .adapter_run(
            "default",
            "headless_browser_dump_dom",
            json!({"url":"https://example.com"}),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("disabled") || err.to_string().contains("policy"));
}

#[tokio::test]
async fn adapter_timeout_is_enforced() {
    let (_dir, kernel, sleeper, _) = boot_with_stubs().await;
    let mut overrides = HashMap::new();
    overrides.insert("browser".into(), sleeper.display().to_string());
    kernel.set_adapter_config(AdapterFileConfig {
        overrides,
        custom: vec![],
        extra_paths: vec![],
        ..Default::default()
    });
    let err = kernel
        .adapter_run(
            "default",
            "headless_browser_dump_dom",
            json!({"url":"https://example.com","timeout_ms": 200}),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("timeout"));
}

#[tokio::test]
async fn mcp_registers_adapter_tools() {
    let (_dir, kernel, _, _) = boot_with_stubs().await;
    let mcp = McpServer::new(kernel);
    let listed = mcp
        .handle_value(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}))
        .await
        .unwrap();
    let tools = listed["result"]["tools"].as_array().unwrap();
    for name in [
        "adapters_list",
        "headless_browser_dump_dom",
        "headless_browser_screenshot",
        "headless_browser_pdf",
        "headless_browser_interact",
        "headless_browser_close",
        "headless_blender_render",
        "headless_blender_python",
        "headless_custom_run",
    ] {
        assert!(tools.iter().any(|t| t["name"] == name), "missing {name}");
    }

    let listed = mcp
        .handle_value(json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"adapters_list","arguments":{}}
        }))
        .await
        .unwrap();
    assert_eq!(listed["result"]["isError"], false);
    let text = listed["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("browser"));
}

#[tokio::test]
async fn browser_returns_when_host_chrome_hangs_after_output() {
    let (dir, kernel, _, _) = boot_with_stubs().await;
    let stubs = dir.path().join("stubs");
    let hanging = write_python_stub(&stubs, "hanging-cdp-chrome", interactive_browser_stub());
    let mut overrides = HashMap::new();
    overrides.insert("browser".into(), hanging.display().to_string());
    kernel.set_adapter_config(AdapterFileConfig {
        overrides,
        custom: vec![],
        extra_paths: vec![],
        ..Default::default()
    });
    kernel
        .vfs_write("default", "page.html", b"<html><body>hi</body></html>")
        .unwrap();

    let dump = kernel
        .adapter_run(
            "default",
            "headless_browser_dump_dom",
            json!({"html_path":"page.html","output":"dom.html","timeout_ms": 4000}),
        )
        .await
        .unwrap();
    assert!(dump.stdout.contains("navigated") || dump.stdout.contains("<html"));
    assert!(dump.duration_ms < 4000);

    let shot = kernel
        .adapter_run(
            "default",
            "headless_browser_screenshot",
            json!({"url":"https://example.com","output":"shot.png","timeout_ms": 4000}),
        )
        .await
        .unwrap();
    assert_eq!(shot.outputs, vec!["shot.png".to_string()]);
    assert_eq!(
        kernel.vfs_read("default", "shot.png").unwrap(),
        b"png-bytes"
    );
    assert!(shot.duration_ms < 4000);
}

#[tokio::test]
async fn browser_gpu_and_wait_ms_are_forwarded() {
    let (_dir, kernel, _, _) = boot_with_stubs().await;
    let dump = kernel
        .adapter_run(
            "default",
            "headless_browser_dump_dom",
            json!({"url":"https://example.com","gpu":true,"wait_ms":10}),
        )
        .await
        .unwrap();
    assert!(!dump.args.iter().any(|a| a == "--disable-gpu"));
    if cfg!(windows) || osminiai::adapters::site_profiles::detect_hardware_gpu() {
        assert!(!dump.args.iter().any(|a| a == "--enable-unsafe-swiftshader"));
    }
    assert!(!dump
        .args
        .iter()
        .any(|a| a.starts_with("--virtual-time-budget=")));
    assert!(dump.args.iter().any(|a| a == "--enable-webgl"));
    assert!(dump.args.iter().any(|a| a == "--remote-debugging-port=0"));

    let safe = kernel
        .adapter_run(
            "default",
            "headless_browser_dump_dom",
            json!({"url":"https://example.com","no_auto":true}),
        )
        .await
        .unwrap();
    if cfg!(windows) {
        assert!(safe.args.iter().any(|a| a == "--disable-gpu"));
        assert!(!safe.args.iter().any(|a| a == "--enable-unsafe-swiftshader"));
    } else {
        assert!(!safe.args.iter().any(|a| a == "--disable-gpu"));
        assert!(safe.args.iter().any(|a| a == "--use-gl=angle"));
        let vrooom = cfg!(target_os = "linux")
            && !osminiai::adapters::site_profiles::detect_hardware_gpu()
            && osminiai::adapters::vrooom::vrooom_status().usable;
        assert_eq!(safe.args.iter().any(|a| a == "--use-angle=vulkan"), vrooom);
        assert_eq!(safe.args.iter().any(|a| a == "--use-angle=swiftshader"), !vrooom);
        assert_eq!(safe.args.iter().any(|a| a == "--enable-unsafe-swiftshader"), !vrooom);
    }
    assert!(safe
        .args
        .iter()
        .any(|a| a == "--disable-background-timer-throttling"));
    assert!(safe
        .args
        .iter()
        .any(|a| a == "--disable-backgrounding-occluded-windows"));
    assert!(safe
        .args
        .iter()
        .any(|a| a == "--disable-renderer-backgrounding"));
    assert!(!safe
        .args
        .iter()
        .any(|a| a.starts_with("--virtual-time-budget=")));
}

#[tokio::test]
async fn persistent_profile_is_reused_and_fresh_profile_is_temporary() {
    let (dir, kernel, _, _) = boot_with_stubs().await;
    let first = kernel
        .adapter_run(
            "default",
            "headless_browser_dump_dom",
            json!({"url":"https://example.com","no_auto":true}),
        )
        .await
        .unwrap();
    let first_profile = first
        .args
        .iter()
        .find(|a| a.starts_with("--user-data-dir="))
        .cloned()
        .unwrap();
    let expected = dir
        .path()
        .join("home")
        .join("browser-profiles")
        .join("software");
    assert!(
        first_profile.contains("browser-profiles") && first_profile.contains("software"),
        "{first_profile}"
    );
    assert!(expected.exists());
    std::fs::create_dir_all(expected.join("ShaderCache")).unwrap();
    std::fs::write(expected.join("ShaderCache").join("keep.bin"), b"shader").unwrap();

    let second = kernel
        .adapter_run(
            "default",
            "headless_browser_dump_dom",
            json!({"url":"https://example.com","no_auto":true}),
        )
        .await
        .unwrap();
    let second_profile = second
        .args
        .iter()
        .find(|a| a.starts_with("--user-data-dir="))
        .cloned()
        .unwrap();
    assert_eq!(first_profile, second_profile);
    assert_eq!(
        std::fs::read(expected.join("ShaderCache").join("keep.bin")).unwrap(),
        b"shader"
    );

    let fresh = kernel
        .adapter_run(
            "default",
            "headless_browser_dump_dom",
            json!({"url":"https://example.com","fresh_profile":true}),
        )
        .await
        .unwrap();
    let fresh_profile = fresh
        .args
        .iter()
        .find(|a| a.starts_with("--user-data-dir="))
        .cloned()
        .unwrap();
    assert_ne!(fresh_profile, first_profile);
    assert!(!fresh_profile.contains("browser-profiles"));
}

#[tokio::test]
async fn interact_ai_fast_wait_stable_and_multi_shot() {
    let (_dir, kernel) = boot_with_interactive_stub().await;
    let result = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 15000,
                "ai_fast": true,
                "wait_stable": true,
                "steps": [
                    {"action":"navigate","url":"https://example.com"},
                    {"action":"wait_stable","timeout_ms":1000},
                    {"action":"screenshot","output":"angle-a.png"},
                    {"action":"eval_js","expression":"1+1"},
                    {"action":"screenshot","output":"angle-b.png"}
                ]
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        kernel.vfs_read("default", "angle-a.png").unwrap(),
        b"png-bytes"
    );
    assert_eq!(
        kernel.vfs_read("default", "angle-b.png").unwrap(),
        b"png-bytes"
    );
    let payload: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(
        payload["screenshots"],
        json!(["angle-a.png", "angle-b.png"])
    );
    assert!(payload["timings"]["total_ms"].as_u64().is_some());
    assert!(payload["timings"]["profile_mode"]
        .as_str()
        .unwrap()
        .contains("ai-fast"));
    assert!(payload["steps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|step| step["action"] == "wait_stable"));
    assert!(result
        .args
        .iter()
        .any(|a| a.starts_with("--user-data-dir=")));
}

#[tokio::test]
async fn blender_frame_range_engine_device_and_adapter_timeout() {
    let (_dir, kernel, _, _) = boot_with_stubs().await;
    kernel
        .vfs_write("default", "scene.blend", b"blend")
        .unwrap();
    let render = kernel
        .adapter_run(
            "default",
            "headless_blender_render",
            json!({
                "scene":"scene.blend",
                "output":"frame.png",
                "frame_start": 2,
                "frame_end": 4,
                "animation": true,
                "engine": "CYCLES",
                "device": "CPU"
            }),
        )
        .await
        .unwrap();
    assert!(render.args.windows(2).any(|w| w[0] == "-s" && w[1] == "2"));
    assert!(render.args.windows(2).any(|w| w[0] == "-e" && w[1] == "4"));
    assert!(render.args.iter().any(|a| a == "-a"));
    assert!(render
        .args
        .windows(2)
        .any(|w| w[0] == "-E" && w[1] == "CYCLES"));
    assert!(render
        .args
        .windows(2)
        .any(|w| w[0] == "--cycles-device" && w[1] == "CPU"));
    assert!(render
        .args
        .iter()
        .any(|a| a.contains("osminiai_blender_bootstrap.py")));

    let (_dir, kernel, sleeper, _) = boot_with_stubs().await;
    let mut overrides = HashMap::new();
    overrides.insert("browser".into(), sleeper.display().to_string());
    kernel.set_adapter_config(AdapterFileConfig {
        overrides,
        timeouts: HashMap::from([("browser".into(), 200)]),
        ..Default::default()
    });
    let err = kernel
        .adapter_run(
            "default",
            "headless_browser_dump_dom",
            json!({"url":"https://example.com"}),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("timeout"));
}

#[tokio::test]
async fn read_only_mounts_block_writes_and_escapes() {
    let (dir, kernel, _, _) = boot_with_stubs().await;
    let assets = dir.path().join("assets");
    fs::create_dir_all(assets.join("tex")).unwrap();
    fs::write(assets.join("tex/wood.txt"), b"oak").unwrap();
    fs::write(dir.path().join("secret.txt"), b"nope").unwrap();
    kernel
        .mount_add(&assets.display().to_string(), "assets", false)
        .unwrap();
    assert_eq!(
        kernel
            .vfs_read("default", "mounts/assets/tex/wood.txt")
            .unwrap(),
        b"oak"
    );
    assert!(kernel
        .vfs_write("default", "mounts/assets/tex/wood.txt", b"hack")
        .is_err());
    assert!(kernel
        .vfs_read("default", "mounts/assets/../secret.txt")
        .is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), assets.join("link.txt")).unwrap();
        assert!(kernel
            .vfs_read("default", "mounts/assets/link.txt")
            .is_err());
    }

    kernel
        .vfs_write("default", "scene.blend", b"blend")
        .unwrap();
    let render = kernel
        .adapter_run(
            "default",
            "headless_blender_render",
            json!({"scene":"mounts/assets/tex/wood.txt","output":"from-mount.png","frame":1}),
        )
        .await
        .unwrap();
    assert!(render
        .args
        .iter()
        .any(|a| a.contains("wood.txt") && a.contains("assets")));
}

fn interactive_browser_stub() -> &'static str {
    r#"#!/usr/bin/env python3
import base64, hashlib, json, os, socket, struct, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
STATE = {
    "html": "<html><body>blank</body></html>",
    "value": "",
    "init": [],
    "width": 1280,
    "height": 720,
    "pages": {"1": True},
    "next_page": 2,
    "port": 0,
}

def user_data_dir(argv):
    for arg in argv:
        if arg.startswith("--user-data-dir="):
            return arg.split("=", 1)[1]
    return None

class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *_args):
        return
    def do_GET(self):
        host = self.headers.get("Host", "127.0.0.1")
        if self.path.startswith("/json/version"):
            body = json.dumps({"webSocketDebuggerUrl": f"ws://{host}/devtools/browser/stub"}).encode()
            self.send_response(200); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body); return
        if self.path.startswith("/json/list"):
            pages = []
            for pid in STATE["pages"]:
                pages.append({"id": pid, "type":"page","webSocketDebuggerUrl": f"ws://{host}/devtools/page/{pid}"})
            body = json.dumps(pages).encode()
            self.send_response(200); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body); return
        if self.headers.get("Upgrade", "").lower() == "websocket":
            key = self.headers.get("Sec-WebSocket-Key", "")
            accept = base64.b64encode(hashlib.sha1((key + GUID).encode()).digest()).decode()
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", accept)
            self.end_headers()
            conn = self.connection
            while True:
                msg = ws_recv(conn)
                if msg is None:
                    break
                req = json.loads(msg)
                result, events = handle_cdp(req)
                ws_send(conn, json.dumps({"id": req.get("id"), "result": result}))
                for event in events:
                    ws_send(conn, json.dumps(event))
            return
        self.send_response(404); self.end_headers()

def handle_cdp(req):
    method = req.get("method")
    params = req.get("params") or {}
    events = []
    if method == "Browser.getVersion":
        return {"protocolVersion": "1.3", "product": "osminiai-stub"}, events
    if method == "Target.getTargets":
        infos = [{"targetId": pid, "type": "page", "url": "about:blank"} for pid in STATE["pages"]]
        return {"targetInfos": infos}, events
    if method == "Page.removeScriptToEvaluateOnNewDocument":
        STATE["init"] = []
        return {}, events
    if method in ("Network.clearBrowserCookies", "Storage.clearDataForOrigin", "Emulation.clearDeviceMetricsOverride"):
        return {}, events
    if method == "DOM.getDocument":
        return {"root":{"nodeId":1}}, events
    if method == "DOM.querySelector":
        assert params == {"nodeId":1, "selector":'#file'}
        return {"nodeId":2}, events
    if method == "DOM.setFileInputFiles":
        assert params["nodeId"] == 2 and len(params["files"]) == 1
        assert open(params["files"][0], "rb").read() == bytes([0, 255])
        return {}, events
    if method == "Page.getFrameTree":
        return {"frameTree":{"frame":{"id":"frame"}}}, events
    if method == "Network.loadNetworkResource":
        assert params["frameId"] == "frame" and params["options"]["includeCredentials"]
        return {"resource":{"stream":"bin","success":True,"httpStatusCode":200}}, events
    if method == "IO.read":
        assert params["handle"] == "bin" and params["size"] <= 65536
        return {"data":"AP8=", "base64Encoded":True, "eof":True}, events
    if method == "Input.dispatchMouseEvent":
        if params["type"] == "mouseReleased" and params["button"] == "left":
            STATE["html"] = "<html><body>clicked</body></html>"
        return {}, events
    if method == "Input.insertText":
        STATE["value"] = params["text"]
        return {}, events
    if method == "Input.dispatchKeyEvent":
        STATE[params["type"]] = params["modifiers"]
        return {}, events
    if method == "Runtime.evaluate":
        expr = params.get("expression", "")
        value = None
        stripped = expr.strip()
        if "outerHTML" in expr:
            value = STATE["html"]
        elif "querySelector" in expr and "!!" in expr:
            value = True
        elif "getClientRects" in expr:
            if '#covered' in expr and "return 'element_covered'" in expr:
                value = "element_covered"
            elif '#missing' in expr and "return 'selector_not_found'" in expr:
                value = "selector_not_found"
            else:
                value = [45, 67]
        elif "?.value" in expr:
            value = STATE["value"]
        elif stripped == "keys":
            value = [STATE["keyDown"], STATE["keyUp"]]
        elif stripped in ("1+1", "1 + 1"):
            value = 2
        elif stripped in ("false", "0", "null", "undefined"):
            value = False
        elif stripped in ("true", "window.ready", "window.ready === true"):
            value = True
        elif "localStorage" in expr or "__init" in expr:
            value = STATE["html"]
        else:
            value = expr
        kind = "string" if isinstance(value, str) else "number" if isinstance(value, (int, float)) and not isinstance(value, bool) else "boolean"
        return {"result": {"type": kind, "value": value}}, events
    if method == "Page.navigate":
        url = params.get("url", "")
        if url == "about:blank":
            STATE["html"] = "<html><body>blank</body></html>"
            events.append({"method": "Page.domContentEventFired", "params": {"timestamp": 1}})
            events.append({"method": "Page.loadEventFired", "params": {"timestamp": 2}})
            events.append({"method": "Page.lifecycleEvent", "params": {"name": "load"}})
            return {"frameId": "1"}, events
        marker = "init" if STATE["init"] else "navigated"
        STATE["html"] = f"<html><body>{marker}</body></html>"
        events.append({"method": "Page.domContentEventFired", "params": {"timestamp": 1}})
        events.append({"method": "Page.loadEventFired", "params": {"timestamp": 2}})
        events.append({"method": "Page.lifecycleEvent", "params": {"name": "load"}})
        return {"frameId": "1"}, events
    if method == "Page.addScriptToEvaluateOnNewDocument":
        STATE["init"].append(params.get("source", ""))
        return {"identifier": "1"}, events
    if method == "Emulation.setDeviceMetricsOverride":
        STATE["width"] = params.get("width", STATE["width"])
        STATE["height"] = params.get("height", STATE["height"])
        return {}, events
    if method == "Page.captureScreenshot":
        return {"data": base64.b64encode(b"png-bytes").decode()}, events
    if method == "Page.printToPDF":
        return {"data": base64.b64encode(b"pdf-bytes").decode()}, events
    if method == "Target.createTarget":
        pid = str(STATE["next_page"])
        STATE["next_page"] += 1
        STATE["pages"][pid] = True
        return {"targetId": pid}, events
    if method == "Target.closeTarget":
        pid = str(params.get("targetId", ""))
        STATE["pages"].pop(pid, None)
        if not STATE["pages"]:
            STATE["pages"]["1"] = True
        return {"success": True}, events
    return {}, events

def ws_recv(conn):
    hdr = recvn(conn, 2)
    if not hdr:
        return None
    ln = hdr[1] & 0x7F
    if ln == 126:
        ln = struct.unpack("!H", recvn(conn, 2))[0]
    elif ln == 127:
        ln = struct.unpack("!Q", recvn(conn, 8))[0]
    mask = recvn(conn, 4) if hdr[1] & 0x80 else b"\x00\x00\x00\x00"
    data = bytearray(recvn(conn, ln))
    for i in range(len(data)):
        data[i] ^= mask[i % 4]
    return data.decode()

def ws_send(conn, text):
    data = text.encode()
    hdr = bytearray([0x81])
    if len(data) < 126:
        hdr.append(len(data))
    else:
        hdr.append(126)
        hdr.extend(struct.pack("!H", len(data)))
    conn.sendall(hdr + data)

def recvn(conn, n):
    buf = b""
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            return b""
        buf += chunk
    return buf

def main():
    profile = user_data_dir(sys.argv)
    if not profile:
        sys.exit(2)
    os.makedirs(profile, exist_ok=True)
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = httpd.server_address[1]
    with open(os.path.join(profile, "DevToolsActivePort"), "w", encoding="utf-8") as fh:
        fh.write(f"{port}\n/devtools/browser/stub\n")
    sys.stderr.write(f"DevTools listening on ws://127.0.0.1:{port}/devtools/browser/stub\n")
    sys.stderr.flush()
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    time.sleep(300)

if __name__ == "__main__":
    main()
"#
}

fn write_python_stub(dir: &Path, name: &str, body: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let py = dir.join(format!("{name}.py"));
        fs::write(&py, body).unwrap();
        let cmd = dir.join(format!("{name}.cmd"));
        fs::write(
            &cmd,
            format!("@echo off\r\npython \"{}\" %*\r\n", py.display()),
        )
        .unwrap();
        cmd
    }
    #[cfg(not(windows))]
    {
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).unwrap();
        path
    }
}

#[tokio::test]
async fn interactive_browser_runs_cdp_steps() {
    let (dir, kernel, _, _) = boot_with_stubs().await;
    let stubs = dir.path().join("stubs");
    let chrome = write_python_stub(&stubs, "interactive-chrome", interactive_browser_stub());
    let mut overrides = HashMap::new();
    overrides.insert("browser".into(), chrome.display().to_string());
    kernel.set_adapter_config(AdapterFileConfig {
        overrides,
        extra_paths: vec![stubs.display().to_string()],
        ..Default::default()
    });
    kernel.vfs_write("default", "input.bin", &[0,255]).unwrap();
    let result = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 15000,
                "wait_ms": 10,
                "steps": [
                    {"action":"navigate","url":"https://example.com"},
                    {"action":"wait_for_selector","selector":"#app","timeout_ms":1000},
                    {"action":"click","selector":"button"},
                    {"action":"type","selector":"input","text":"hello"},
                    {"action":"press","key":"a","modifiers":["Control"]},
                    {"action":"eval_js","expression":"keys"},
                    {"action":"upload","selector":"#file","path":"input.bin"},
                    {"action":"download","url":"https://example.com/file","output":"out.bin"},
                    {"action":"eval_js","expression":"1+1"},
                    {"action":"screenshot","output":"interact.png"},
                    {"action":"dump_dom","output":"interact.html"}
                ]
            }),
        )
        .await
        .unwrap();
    assert!(result.args.iter().any(|a| a == "--remote-debugging-port=0"));
    assert_eq!(
        kernel.vfs_read("default", "interact.png").unwrap(),
        b"png-bytes"
    );
    let html = String::from_utf8(kernel.vfs_read("default", "interact.html").unwrap()).unwrap();
    assert!(html.contains("clicked"));
    assert_eq!(kernel.vfs_read("default", "out.bin").unwrap(), [0,255]);
    let result: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(result["steps"][3]["value"]["value"], "hello");
    assert_eq!(result["steps"][5]["value"], json!([2, 2]));
}

#[tokio::test]
async fn click_failures_are_json_on_adapter_stdout() {
    let (_dir, kernel) = boot_with_interactive_stub().await;
    for (selector, code) in [("#covered", "element_covered"), ("#missing", "selector_not_found")] {
        let result = kernel.adapter_run(
            "default",
            "headless_browser_interact",
            json!({"steps":[{"action":"click","selector":selector}]}),
        ).await.unwrap();
        let body: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
        assert_eq!(body["ok"], false);
        assert_eq!(body["error"]["selector"], selector);
        assert_eq!(body["error"]["code"], code);
        assert!(body["error"]["message"].is_string());
    }
}

async fn boot_with_interactive_stub() -> (tempfile::TempDir, Kernel) {
    let (dir, kernel, _, _) = boot_with_stubs().await;
    let stubs = dir.path().join("stubs");
    let chrome = write_python_stub(&stubs, "interactive-chrome", interactive_browser_stub());
    let mut overrides = HashMap::new();
    overrides.insert("browser".into(), chrome.display().to_string());
    kernel.set_adapter_config(AdapterFileConfig {
        overrides,
        extra_paths: vec![stubs.display().to_string()],
        ..Default::default()
    });
    (dir, kernel)
}

#[tokio::test]
async fn interact_wait_for_init_script_and_viewport_steps() {
    let (_dir, kernel) = boot_with_interactive_stub().await;
    let result = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 15000,
                "width": 800,
                "height": 600,
                "device_scale_factor": 1,
                "wait_until": "load",
                "init_script": "window.__init = true",
                "steps": [
                    {"action":"navigate","url":"https://example.com","wait_until":"domcontentloaded"},
                    {"action":"wait_for","expression":"true","timeout_ms":1000},
                    {"action":"evaluate_on_new_document","expression":"window.__flag=1"},
                    {"action":"set_viewport","width":640,"height":480},
                    {"action":"screenshot","output":"sized.png"},
                    {"action":"dump_dom","output":"init.html"}
                ]
            }),
        )
        .await
        .unwrap();
    assert!(result.args.iter().any(|a| a == "--window-size=800,600"));
    let html = String::from_utf8(kernel.vfs_read("default", "init.html").unwrap()).unwrap();
    assert!(html.contains("init"), "{html}");

    let timeout = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 15000,
                "steps": [
                    {"action":"navigate","url":"https://example.com"},
                    {"action":"wait_for","expression":"false","timeout_ms":150}
                ]
            }),
        )
        .await
        .unwrap_err();
    assert!(timeout.to_string().contains("timeout"), "{timeout}");
}

#[tokio::test]
async fn warm_browser_reuses_process_and_recovers_after_idle() {
    let (_dir, kernel) = boot_with_interactive_stub().await;
    kernel.enable_warm_browser();
    kernel.set_browser_idle_ms(400);

    let first = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 15000,
                "width": 800,
                "height": 600,
                "steps": [
                    {"action":"navigate","url":"https://example.com"},
                    {"action":"screenshot","output":"warm1.png"}
                ]
            }),
        )
        .await
        .unwrap();
    let second = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 15000,
                "steps": [
                    {"action":"navigate","url":"https://example.com"},
                    {"action":"screenshot","output":"warm2.png"}
                ]
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        kernel.vfs_read("default", "warm1.png").unwrap(),
        b"png-bytes"
    );
    assert_eq!(
        kernel.vfs_read("default", "warm2.png").unwrap(),
        b"png-bytes"
    );
    assert!(first.duration_ms < 15_000);
    assert!(second.duration_ms < first.duration_ms + 5_000);
    assert_eq!(kernel.warm_browser_launches().await, 1);
    assert_eq!(kernel.warm_browser_extra_tabs().await, 0);
    let idle = kernel.warm_browser_idle_tab().await;
    assert!(
        idle.is_some(),
        "warm pool should keep an idle tab after sequential calls"
    );

    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    let third = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 15000,
                "steps": [
                    {"action":"navigate","url":"https://example.com"},
                    {"action":"dump_dom"}
                ]
            }),
        )
        .await
        .unwrap();
    assert!(third.stdout.contains("navigated") || third.stdout.contains("init"));

    kernel.shutdown_warm_browser().await;
    kernel
        .adapter_run("default", "headless_browser_close", json!({}))
        .await
        .unwrap();
}

#[tokio::test]
async fn warm_browser_recovers_if_chrome_dies() {
    let (_dir, kernel) = boot_with_interactive_stub().await;
    kernel.enable_warm_browser();
    kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 15000,
                "steps": [{"action":"navigate","url":"https://example.com"}]
            }),
        )
        .await
        .unwrap();
    // Simulate an unexpected death by dropping the warm process, then confirm the
    // next call relaunches Chrome instead of hanging on a dead websocket.
    kernel.shutdown_warm_browser().await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let recovered = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 15000,
                "steps": [
                    {"action":"navigate","url":"https://example.com"},
                    {"action":"screenshot","output":"recovered.png"}
                ]
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        kernel.vfs_read("default", "recovered.png").unwrap(),
        b"png-bytes"
    );
    assert!(recovered.duration_ms < 15_000);
    kernel.shutdown_warm_browser().await;
}

fn chrome_binary() -> Option<PathBuf> {
    for name in [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "chrome",
        "msedge",
    ] {
        if let Ok(path) = which(name) {
            return Some(path);
        }
    }
    None
}

fn which(name: &str) -> std::io::Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{name}.exe"));
            if exe.is_file() {
                return Ok(exe);
            }
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "not found",
    ))
}

fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.len() >= 24, "png too small");
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    (width, height)
}

#[tokio::test]
async fn live_chrome_interact_viewport_init_script_and_wait_for() {
    let Some(chrome) = chrome_binary() else {
        eprintln!("skipping live Chrome test: no browser on PATH");
        return;
    };
    let dir = tempdir().unwrap();
    let mut cfg = KernelConfig::new(dir.path().join("home"));
    cfg.memory_only = true;
    let kernel = Kernel::boot(cfg).await.unwrap();
    let mut overrides = HashMap::new();
    overrides.insert("browser".into(), chrome.display().to_string());
    kernel.set_adapter_config(AdapterFileConfig {
        overrides,
        ..Default::default()
    });
    kernel
        .vfs_write(
            "default",
            "ready.html",
            br#"<!doctype html><html><body><script>
localStorage.setItem('seen', localStorage.getItem('theme') || 'missing');
window.ready = true;
document.body.setAttribute('data-theme', localStorage.getItem('theme') || '');
</script><div id="app">ok</div></body></html>"#,
        )
        .unwrap();

    kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "width": 800,
                "height": 600,
                "init_script": "localStorage.setItem('theme','dark')",
                "steps": [
                    {"action":"navigate","html_path":"ready.html"},
                    {"action":"wait_for","expression":"window.ready === true","timeout_ms":5000},
                    {"action":"eval_js","expression":"localStorage.getItem('theme')"},
                    {"action":"screenshot","output":"live.png"},
                    {"action":"set_viewport","width":640,"height":480},
                    {"action":"screenshot","output":"live-small.png"},
                    {"action":"dump_dom","output":"live.html"}
                ]
            }),
        )
        .await
        .unwrap();

    let png = kernel.vfs_read("default", "live.png").unwrap();
    assert_eq!(png_size(&png), (800, 600));
    let small = kernel.vfs_read("default", "live-small.png").unwrap();
    assert_eq!(png_size(&small), (640, 480));
    let html = String::from_utf8(kernel.vfs_read("default", "live.html").unwrap()).unwrap();
    assert!(html.contains("data-theme=\"dark\""), "{html}");
}

#[tokio::test]
async fn live_chrome_wait_for_polling_modes_errors_and_navigation() {
    let Some(chrome) = chrome_binary() else {
        eprintln!("skipping live Chrome wait_for test: no browser on PATH");
        return;
    };
    let dir = tempdir().unwrap();
    let mut cfg = KernelConfig::new(dir.path().join("home"));
    cfg.memory_only = true;
    let kernel = Kernel::boot(cfg).await.unwrap();
    let mut overrides = HashMap::new();
    overrides.insert("browser".into(), chrome.display().to_string());
    kernel.set_adapter_config(AdapterFileConfig {
        overrides,
        ..Default::default()
    });
    kernel
        .vfs_write(
            "default",
            "poll.html",
            br#"<!doctype html><html><body><div id="status">init</div><script>
setTimeout(() => { window.__rafReady = true; }, 40);
setTimeout(() => {
  const el = document.createElement('div');
  el.id = 'late-node';
  el.textContent = 'arrived';
  document.body.appendChild(el);
}, 70);
</script></body></html>"#,
        )
        .unwrap();

    // 1. Test default raf, mutation, interval, wait_for_selector, and multi-statement fallback.
    let res = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "steps": [
                    {"action":"navigate","html_path":"poll.html"},
                    {"action":"wait_for","expression":"window.__rafReady === true","timeout_ms":5000},
                    {"action":"wait_for_selector","selector":"#late-node","polling":"mutation","timeout_ms":5000},
                    {"action":"wait_for","expression":"document.querySelector('#late-node')?.textContent === 'arrived'","polling":"interval","interval_ms":20,"timeout_ms":5000},
                    {"action":"wait_for","expression":"const v = 2 + 2; v === 4","timeout_ms":5000}
                ]
            }),
        )
        .await
        .unwrap();
    assert!(res.stdout.contains("\"polling\": \"raf\""), "{}", res.stdout);
    assert!(
        res.stdout.contains("\"polling\": \"mutation\""),
        "{}",
        res.stdout
    );
    assert!(
        res.stdout.contains("\"polling\": \"interval\""),
        "{}",
        res.stdout
    );

    // 2. Throwing expression fails fast with the JS error message (not timeout).
    let err = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "steps": [
                    {"action":"navigate","html_path":"poll.html"},
                    {"action":"wait_for","expression":"(() => { throw new Error('wait-boom'); })()","timeout_ms":5000}
                ]
            }),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("wait-boom"), "{err}");

    // 3. False expression times out cleanly.
    let err = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "steps": [
                    {"action":"navigate","html_path":"poll.html"},
                    {"action":"wait_for","expression":"window.__never === true","timeout_ms":150}
                ]
            }),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("timeout"), "{err}");

    // 4. Navigation during wait_for survives execution context destruction.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.contains("GET /nav2") {
                    "<!doctype html><html><body><div id=\"landed\">yes</div><script>window.__navLanded = true;</script></body></html>"
                } else {
                    "<!doctype html><html><body><script>setTimeout(() => { window.location.href = '/nav2'; }, 40);</script></body></html>"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "steps": [
                    {"action":"navigate","url":format!("http://{addr}/nav1")},
                    {"action":"wait_for","expression":"window.__navLanded === true","timeout_ms":5000},
                    {"action":"wait_for_selector","selector":"#landed","timeout_ms":5000}
                ]
            }),
        )
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn live_chrome_warm_pool_back_to_back_isolation_and_gap_reset() {
    use serde_json::Value;
    let Some(chrome) = chrome_binary() else {
        eprintln!("skipping live Chrome warm-pool isolation test: no browser on PATH");
        return;
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let body = "<!doctype html><html><body><div id=\"ok\">hello</div></body></html>";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let dir = tempdir().unwrap();
    let mut cfg = KernelConfig::new(dir.path().join("home"));
    cfg.memory_only = true;
    let kernel = Kernel::boot(cfg).await.unwrap();
    let mut overrides = HashMap::new();
    overrides.insert("browser".into(), chrome.display().to_string());
    kernel.set_adapter_config(AdapterFileConfig {
        overrides,
        ..Default::default()
    });
    kernel.enable_warm_browser();

    let url = format!("http://{addr}/page");
    let hash_url = format!("http://{addr}/page#sec1");

    // Shot 1: populate localStorage, sessionStorage, cookie, window global, and init_script.
    kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "init_script": "window.__initTag = 'init1';",
                "steps": [
                    {"action":"navigate","url": url},
                    {"action":"eval_js","expression":"localStorage.setItem('k','dirty'); sessionStorage.setItem('s','dirty_ss'); document.cookie='c=dirty'; window.__leaked='shot1'; true"}
                ]
            }),
        )
        .await
        .unwrap();
    let idle_id = kernel.warm_browser_idle_tab().await;
    assert!(idle_id.is_some());

    // Shot 2 (0 ms gap): preempts about:blank, cleans state in-place, replaces init_script,
    // and navigates directly to the same URL. All state from Shot 1 must be gone.
    let shot2 = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "init_script": "window.__initTag = 'init2';",
                "steps": [
                    {"action":"navigate","url": url},
                    {"action":"eval_js","expression":"({ls: localStorage.getItem('k'), ss: sessionStorage.getItem('s'), ck: document.cookie, leaked: window.__leaked || null, initTag: window.__initTag || null})"}
                ]
            }),
        )
        .await
        .unwrap();
    let out2: Value = serde_json::from_str(&shot2.stdout).unwrap();
    let val2 = &out2["steps"][1]["value"];
    assert_eq!(val2["ls"], Value::Null, "{val2}");
    assert_eq!(val2["ss"], Value::Null, "{val2}");
    assert_eq!(val2["ck"], json!(""), "{val2}");
    assert_eq!(val2["leaked"], Value::Null, "{val2}");
    assert_eq!(val2["initTag"], json!("init2"), "{val2}");
    assert_eq!(kernel.warm_browser_launches().await, 1);
    assert_eq!(kernel.warm_browser_extra_tabs().await, 0);
    assert_eq!(kernel.warm_browser_idle_tab().await, idle_id);

    // Shot 2b (0 ms gap, identical init_script): reuses cached init_script cleanly
    // while still isolating localStorage/cookies/globals from Shot 2.
    let shot2b = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "init_script": "window.__initTag = 'init2';",
                "steps": [
                    {"action":"navigate","url": url},
                    {"action":"eval_js","expression":"({ls: localStorage.getItem('k'), ck: document.cookie, initTag: window.__initTag || null})"}
                ]
            }),
        )
        .await
        .unwrap();
    let out2b: Value = serde_json::from_str(&shot2b.stdout).unwrap();
    let val2b = &out2b["steps"][1]["value"];
    assert_eq!(val2b["ls"], Value::Null, "{val2b}");
    assert_eq!(val2b["ck"], json!(""), "{val2b}");
    assert_eq!(val2b["initTag"], json!("init2"), "{val2b}");
    assert_eq!(kernel.warm_browser_extra_tabs().await, 0);

    // Shot 3 (0 ms gap, no leading navigate): must fall back to about:blank reset
    // so previous page DOM/globals are not visible.
    let shot3 = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "steps": [
                    {"action":"eval_js","expression":"({href: location.href, initTag: window.__initTag || null})"}
                ]
            }),
        )
        .await
        .unwrap();
    let out3: Value = serde_json::from_str(&shot3.stdout).unwrap();
    let val3 = &out3["steps"][0]["value"];
    assert_eq!(val3["href"], json!("about:blank"), "{val3}");
    assert_eq!(val3["initTag"], Value::Null, "{val3}");
    assert_eq!(kernel.warm_browser_extra_tabs().await, 0);

    // Shot 4a + 4b (0 ms gap, same-document #hash URL): must reload fresh, not keep old globals.
    kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "steps": [
                    {"action":"navigate","url": hash_url},
                    {"action":"eval_js","expression":"window.__hashLeak = 'dirty'; true"}
                ]
            }),
        )
        .await
        .unwrap();
    let shot4b = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "steps": [
                    {"action":"navigate","url": hash_url},
                    {"action":"eval_js","expression":"window.__hashLeak || null"}
                ]
            }),
        )
        .await
        .unwrap();
    let out4b: Value = serde_json::from_str(&shot4b.stdout).unwrap();
    assert_eq!(out4b["steps"][1]["value"], Value::Null, "{out4b}");

    // Shot 5 (after gap > grace window): background reset runs to completion,
    // and live --tab remains untouched across non-live calls.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let shot5 = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "steps": [
                    {"action":"navigate","url": url},
                    {"action":"eval_js","expression":"({ls: localStorage.getItem('k'), initTag: window.__initTag || null})"}
                ]
            }),
        )
        .await
        .unwrap();
    let out5: Value = serde_json::from_str(&shot5.stdout).unwrap();
    assert_eq!(out5["steps"][1]["value"]["ls"], Value::Null, "{out5}");
    assert_eq!(out5["steps"][1]["value"]["initTag"], Value::Null, "{out5}");
    assert_eq!(kernel.warm_browser_launches().await, 1);
    assert_eq!(kernel.warm_browser_extra_tabs().await, 0);
    assert_eq!(kernel.warm_browser_idle_tab().await, idle_id);

    // Live --tab stays untouched across an interleaved non-live warm call.
    kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "tab": "keepme",
                "steps": [
                    {"action":"navigate","url": url},
                    {"action":"eval_js","expression":"window.__liveState = 'alive'; true"}
                ]
            }),
        )
        .await
        .unwrap();
    kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "steps": [{"action":"navigate","url": url}]
            }),
        )
        .await
        .unwrap();
    let live_check = kernel
        .adapter_run(
            "default",
            "headless_browser_interact",
            json!({
                "timeout_ms": 20000,
                "tab": "keepme",
                "steps": [
                    {"action":"navigate","url": url},
                    {"action":"eval_js","expression":"window.__liveState || null"}
                ]
            }),
        )
        .await
        .unwrap();
    let out_live: Value = serde_json::from_str(&live_check.stdout).unwrap();
    assert_eq!(out_live["steps"][0]["value"]["skipped_navigate"], json!(true));
    assert_eq!(out_live["steps"][1]["value"], json!("alive"), "{out_live}");

    kernel.shutdown_warm_browser().await;
    server.abort();
}

#[tokio::test]
async fn live_chrome_segmented_qa() {
    let Some(chrome) = chrome_binary() else {
        return;
    };
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let mut cfg = KernelConfig::new(dir.path().join("home"));
    cfg.memory_only = true;
    let kernel = Kernel::boot(cfg).await.unwrap();
    kernel.set_adapter_config(AdapterFileConfig {
        overrides: HashMap::from([("browser".into(), chrome.display().to_string())]),
        ..Default::default()
    });
    let path = dir.path().join("state.json");
    let image = dir.path().join("nested/shot.png");
    let hook = dir.path().join("hook.js");
    fs::write(&hook, "window.early = 42").unwrap();
    let url = "https://example.test/probe";
    let routes = json!([
        {"pattern":"prefix:https://example.test/probe","content_type":"text/html","body":r#"
        <button disabled aria-disabled="true" style="pointer-events:none">Start</button>
        <script>
        const button=document.querySelector("button");
        window.before=[localStorage.k,sessionStorage.s,window.early];
        button.onclick=()=>{localStorage.k="one";sessionStorage.s="two"};
        fetch('/chunk.js').then(async r=>{
            if (r.status===201 && r.headers.get("X-Test")==="ok" && await r.text()==="body") {
                button.disabled=false;
                setTimeout(()=>{button.style.pointerEvents="auto";button.removeAttribute("aria-disabled")},100)
            }
        });
        </script>"#},
        {"pattern":"*chunk*.js","body":"body","status":201,"headers":{"X-Test":"ok"}}
    ]);
    let tool = "headless_browser_interact";
    kernel.adapter_run("default",tool,json!({
        "timeout_ms":90000,"init_script":hook,"routes":routes,"url_param":"skip=1","track_events":["click"],
        "state_out":path,"screenshot_path":image,"steps":[
            {"action":"navigate","url":url},
            {"action":"wait_enabled","text":"Start","timeout_ms":4000},
            {"action":"click","selector":"button","wait_enabled":true},
            {"action":"eval_js","expression":"if(before[2]!==42 || location.search!=='?skip=1' || window.__osminiai_qa.click!==1) throw Error('hook failed'); true"}
        ]
    })).await.unwrap();
    assert!(fs::read(image).unwrap().starts_with(b"\x89PNG"));
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["localStorage"]["k"], "one");
    assert_eq!(saved["sessionStorage"]["s"], "two");
    let next = dir.path().join("next.json");
    kernel.adapter_run("default",tool,json!({
        "state_in":path,"state_out":next,"routes":routes,"max_ms":3000,"steps":[
            {"action":"navigate","url":url},
            {"action":"eval_js","expression":"localStorage.restored=before.slice(0,2).join(',')"},
            {"action":"wait_ms","ms":5000}
        ]
    })).await.unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(next).unwrap()).unwrap();
    assert_eq!(saved["localStorage"]["restored"], "one,two");
}

#[tokio::test]
async fn qa_adapter_schema_paths_and_budgets() {
    use osminiai::adapters::{cdp, daemon, host_output::HostRoots};

    let (_dir, kernel, _, _) = boot_with_stubs().await;
    let tools = McpServer::new(kernel)
        .handle_value(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}))
        .await
        .unwrap();
    let schema = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "headless_browser_interact")
        .unwrap();
    for key in [
        "routes", "timeout_ms", "state_in", "state_out", "init_script", "track_events",
        "preset", "url_param", "screenshot_path",
    ] {
        assert!(schema["inputSchema"]["properties"][key].is_object(), "{key}");
    }

    let cwd = std::env::current_dir().unwrap();
    let output = tempfile::tempdir_in(&cwd).unwrap();
    let relative = output.path().strip_prefix(&cwd).unwrap().join("qa/shot.png");
    let args = json!({
        "url":"https://example.test/",
        "timeout_ms":150000,
        "preset":"fast-webgl",
        "routes":[{"pattern":"*chunk*.js","body":"void 0","content_type":"text/javascript"}],
        "screenshot_path":relative
    });
    let opts = cdp::InteractOptions::from_args(&args, 30000).unwrap();
    assert_eq!(opts.url_overrides[0].body.as_deref(),Some("void 0"));
    assert_eq!(opts.nav_timeout_ms(), 150000);
    assert_eq!(daemon::forward_request_timeout_ms(&args),180000);
    let steps = cdp::parse_steps(&args).unwrap();
    let shot = steps.last().unwrap();
    assert!(shot.output.is_none());
    let roots = HostRoots::new([cwd],None);
    roots.write(shot.output_host.as_deref().unwrap(), b"image",None).unwrap();
    assert_eq!(fs::read(output.path().join("qa/shot.png")).unwrap(), b"image");
}

#[tokio::test]
async fn kernel_usage_captures_child_stderr_and_resets_streak() {
    let (dir, kernel, _, _) = boot_with_stubs().await;
    let home = dir.path().join("home");
    fs::write(
        home.join("usage-log.json"),
        r#"{"enabled":true,"bot":"test"}"#,
    )
    .unwrap();
    let stubs = dir.path().join("stubs");
    let failing_stub = if cfg!(windows) {
        "@echo off\nif \"%~1\"==\"-version\" (\necho ffmpeg version test\nexit /b 0\n)\necho broken>&2\necho TOKEN=hidden>&2\nexit /b 3\n"
    } else {
        "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then echo ffmpeg version test; exit 0; fi\necho broken >&2\necho TOKEN=hidden >&2\nexit 3\n"
    };
    write_stub(&stubs, "ffmpeg-stub", failing_stub);
    let run = || {
        kernel.adapter_run(
            "default",
            "headless_custom_run",
            json!({"name":"ffmpeg","args":[]}),
        )
    };
    let err = run().await.unwrap_err();
    assert!(err.to_string().contains("broken"), "{err}");
    let log = fs::read_dir(home.join("usage/test"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let row: serde_json::Value = serde_json::from_str(&fs::read_to_string(log).unwrap()).unwrap();
    let text = row["error"].as_str().unwrap();
    assert!(text.contains("broken") && !text.contains("hidden") && !text.contains('\n'));
    write_stub(&stubs, "ffmpeg-stub", custom_stub());
    run().await.unwrap();
    if let Ok(state) = fs::read(home.join("adapter_backoff.json")) {
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&state).unwrap(),
            json!({})
        );
    }
}
