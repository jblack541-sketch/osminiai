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

fn browser_stub() -> &'static str {
    if cfg!(windows) {
        r#"@echo off
setlocal enabledelayedexpansion
set DUMP=0
set OUT=
:loop
if "%~1"=="" goto done
if "%~1"=="--dump-dom" set DUMP=1
echo %~1 | findstr /b "--screenshot=" >nul && set OUT=%~1
echo %~1 | findstr /b "--print-to-pdf=" >nul && set OUT=%~1
shift
goto loop
:done
if defined OUT (
  set FILE=!OUT:*:=!
  echo stub-bytes> "!FILE!"
)
if "%DUMP%"=="1" echo ^<html^>^<body^>stub-dom^</body^>^</html^>
exit /b 0
"#
    } else {
        r#"#!/bin/sh
dump=0
out=""
for arg in "$@"; do
  case "$arg" in
    --dump-dom) dump=1 ;;
    --screenshot=*) out="${arg#--screenshot=}" ;;
    --print-to-pdf=*) out="${arg#--print-to-pdf=}" ;;
  esac
done
if [ -n "$out" ]; then
  mkdir -p "$(dirname "$out")"
  printf 'stub-bytes' > "$out"
fi
if [ "$dump" = 1 ]; then
  printf '%s\n' '<html><body>stub-dom</body></html>'
fi
exit 0
"#
    }
}

fn blender_stub() -> &'static str {
    if cfg!(windows) {
        r#"@echo off
set OUT=
:loop
if "%~1"=="" goto done
if "%~1"=="-o" (
  shift
  set OUT=%~1
)
shift
goto loop
:done
if defined OUT echo blender-bytes> "%OUT%"
exit /b 0
"#
    } else {
        r#"#!/bin/sh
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
if exist in.txt copy /y in.txt out.txt >nul
echo custom-ok
exit /b 0
"#
    } else {
        r#"#!/bin/sh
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

fn hanging_browser_stub() -> &'static str {
    if cfg!(windows) {
        r#"@echo off
setlocal enabledelayedexpansion
set DUMP=0
set OUT=
:loop
if "%~1"=="" goto done
if "%~1"=="--dump-dom" set DUMP=1
echo %~1 | findstr /b "--screenshot=" >nul && set OUT=%~1
echo %~1 | findstr /b "--print-to-pdf=" >nul && set OUT=%~1
shift
goto loop
:done
if defined OUT (
  set FILE=!OUT:*:=!
  echo stub-bytes> "!FILE!"
)
if "%DUMP%"=="1" echo ^<html^>^<body^>hang-dom^</body^>^</html^>
ping -n 20 127.0.0.1 >nul
exit /b 0
"#
    } else {
        r#"#!/bin/sh
dump=0
out=""
for arg in "$@"; do
  case "$arg" in
    --dump-dom) dump=1 ;;
    --screenshot=*) out="${arg#--screenshot=}" ;;
    --print-to-pdf=*) out="${arg#--print-to-pdf=}" ;;
  esac
done
if [ -n "$out" ]; then
  mkdir -p "$(dirname "$out")"
  printf 'stub-bytes' > "$out"
fi
if [ "$dump" = 1 ]; then
  printf '%s\n' '<html><body>hang-dom</body></html>'
fi
sleep 20
exit 0
"#
    }
}

async fn boot_with_stubs() -> (tempfile::TempDir, Kernel, PathBuf, PathBuf) {
    let dir = tempdir().unwrap();
    let stubs = dir.path().join("stubs");
    fs::create_dir_all(&stubs).unwrap();
    let chrome = write_stub(&stubs, "google-chrome", browser_stub());
    let blender = write_stub(&stubs, "blender", blender_stub());
    let custom = write_stub(&stubs, "ffmpeg-stub", custom_stub());
    let sleeper = write_stub(&stubs, "sleepy-chrome", sleeper_stub());
    let _hanging = write_stub(&stubs, "hanging-chrome", hanging_browser_stub());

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
    assert!(dump.stdout.contains("stub-dom"));
    let saved = String::from_utf8(kernel.vfs_read("default", "dom.html").unwrap()).unwrap();
    assert!(saved.contains("stub-dom"));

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
        b"stub-bytes"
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
        b"stub-bytes"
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
    let (_dir, kernel, _, hanging) = boot_with_stubs().await;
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
    assert!(dump.stdout.contains("hang-dom"));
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
        b"stub-bytes"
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
            json!({"url":"https://example.com","gpu":true,"wait_ms":8000}),
        )
        .await
        .unwrap();
    assert!(!dump.args.iter().any(|a| a == "--disable-gpu"));
    assert!(dump.args.iter().any(|a| a == "--virtual-time-budget=8000"));
    assert!(dump.args.iter().any(|a| a == "--enable-webgl"));

    let safe = kernel
        .adapter_run(
            "default",
            "headless_browser_dump_dom",
            json!({"url":"https://example.com"}),
        )
        .await
        .unwrap();
    assert!(safe.args.iter().any(|a| a == "--disable-gpu"));
    assert!(safe.args.iter().any(|a| a == "--virtual-time-budget=3000"));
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
    assert!(render.args.windows(2).any(|w| w[0] == "-E" && w[1] == "CYCLES"));
    assert!(render
        .args
        .windows(2)
        .any(|w| w[0] == "--cycles-device" && w[1] == "CPU"));
    assert!(render.args.iter().any(|a| a.contains("osminiai_blender_bootstrap.py")));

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
STATE = {"html": "<html><body>blank</body></html>", "value": ""}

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
            body = json.dumps({"webSocketDebuggerUrl": f"ws://{host}/devtools/page/1"}).encode()
            self.send_response(200); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body); return
        if self.path.startswith("/json/list"):
            body = json.dumps([{"type":"page","webSocketDebuggerUrl": f"ws://{host}/devtools/page/1"}]).encode()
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
                result = handle_cdp(req)
                ws_send(conn, json.dumps({"id": req.get("id"), "result": result}))
            return
        self.send_response(404); self.end_headers()

def handle_cdp(req):
    method = req.get("method")
    params = req.get("params") or {}
    if method == "Runtime.evaluate":
        expr = params.get("expression", "")
        value = None
        if "outerHTML" in expr:
            value = STATE["html"]
        elif "querySelector" in expr and "!!" in expr:
            value = True
        elif "el.click" in expr:
            STATE["html"] = "<html><body>clicked</body></html>"
            value = True
        elif "el.value" in expr:
            value = STATE["value"] or "typed"
        elif expr.strip() in ("1+1", "1 + 1"):
            value = 2
        else:
            value = expr
        return {"result": {"type": "string" if isinstance(value, str) else "number" if isinstance(value, (int, float)) else "boolean", "value": value}}
    if method == "Page.navigate":
        STATE["html"] = "<html><body>navigated</body></html>"
        return {"frameId": "1"}
    if method == "Page.captureScreenshot":
        return {"data": base64.b64encode(b"png-bytes").decode()}
    return {}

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
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    time.sleep(60)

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
    assert!(html.contains("clicked") || html.contains("navigated"));
}

