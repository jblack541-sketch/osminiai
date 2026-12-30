#!/usr/bin/env python3
"""Foreground supervisor for the OSminiAI container (Altare Docker App or any Docker host).

Starts and watches: the switchboard (router), the agents dashboard, the job worker,
the userspace Tailscale helper (outbound private Team link) and a minimal health
endpoint. Restarts anything that stops, and shuts everything down cleanly on
SIGTERM/SIGINT. All data lives under OSMINIAI_DATA (default /data).
"""
import json
import os
import signal
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

APP = Path(os.environ.get("OSMINIAI_APP", "/opt/osminiai"))
DATA = Path(os.environ.get("OSMINIAI_DATA", "/data"))
KIT = DATA / "free-ai-stack"
HOME = DATA / "home"
CONTROL = DATA / "control"
LOGS = DATA / "logs"
RUN = DATA / "run"
AGENT_PORT = int(os.environ.get("OSMINIAI_CLOUD_AGENT_PORT", "7430"))
FEED_PORT = int(os.environ.get("OSMINIAI_FEED_PORT", "7429"))
# Altare gives the app's public port in PORT (or SERVER_PORT). Only /health answers there.
HEALTH_PORT = int(os.environ.get("PORT") or os.environ.get("SERVER_PORT") or os.environ.get("OSMINIAI_HEALTH_PORT") or "8080")

stopping = threading.Event()
procs = {}
restarts = {}
lock = threading.Lock()
started_at = time.time()


def log(msg):
    print(f"[supervisor {time.strftime('%H:%M:%S')}] {msg}", flush=True)


def prepare_data():
    for d in (DATA, HOME, CONTROL, LOGS, RUN, CONTROL / "logs"):
        d.mkdir(parents=True, exist_ok=True)
    import shutil
    if not KIT.exists():
        shutil.copytree(APP / "free-ai-stack", KIT, ignore=shutil.ignore_patterns(".env", ".venv"))
    else:
        # Keep the kit current after an image update, but keep .env and the Python environment.
        shutil.copytree(APP / "free-ai-stack", KIT, dirs_exist_ok=True, ignore=shutil.ignore_patterns(".env", ".venv"))
    venv = KIT / ".venv"
    if venv.is_symlink() or not venv.exists():
        if venv.is_symlink():
            venv.unlink()
        venv.symlink_to(APP / "venv")
    os.chmod(HOME, 0o700)
    env_file = KIT / ".env"
    if not env_file.exists():
        example = KIT / ".env.example"
        env_file.write_text(example.read_text() if example.exists() else "")
    os.chmod(env_file, 0o600)
    # Random switchboard password if missing; never printed.
    import re, secrets
    text = env_file.read_text(encoding="utf-8-sig")
    m = re.search(r"(?m)^[ \t]*(?:export[ \t]+)?LITELLM_MASTER_KEY[ \t]*=(.*)$", text)
    val = m.group(1).strip().strip("'\"") if m else ""
    if not val or val == "change-me-to-a-long-random-string":
        line = "LITELLM_MASTER_KEY=sk-" + secrets.token_hex(24)
        text = text[: m.start()] + line + text[m.end():] if m else text.rstrip("\n") + "\n" + line + "\n"
        env_file.write_text(text)
    marker = HOME / "cloud-server"
    marker.mkdir(exist_ok=True)
    role = marker / "role.json"
    if not role.exists():
        role.write_text(json.dumps({"role": "cloud-server"}))
    # Team feed on loopback only; the Tailscale helper forwards the private tailnet port to it.
    prefs_path = HOME / "companion.json"
    try:
        prefs = json.loads(prefs_path.read_text())
    except Exception:
        prefs = {}
    prefs["remote_enabled"] = True
    prefs["remote_upnp"] = False
    prefs["remote_port"] = FEED_PORT
    if not prefs.get("remote_token"):
        import secrets
        prefs["remote_token"] = secrets.token_hex(32)
    prefs_path.write_text(json.dumps(prefs, indent=2))
    os.chmod(prefs_path, 0o600)


def base_env():
    env = dict(os.environ)
    env.update({
        "OSMINIAI_HOME": str(HOME),
        "OSMINIAI_AUTOSTART_FREE_STACK": "0",
        "OSMINIAI_NO_UPDATE": "1",
        "OSMINIAI_NO_COMPANION": "1",
        "OSMINIAI_NO_MINI": "1",
        "OSMINIAI_FEED_BIND": os.environ.get("OSMINIAI_FEED_BIND", "0.0.0.0"),
        "OSMINIAI_CONTAINER": "1",
        "OSMINIAI_SERVER_CONTROL_DIR": str(CONTROL),
        "HOME": str(DATA / "user"),
    })
    (DATA / "user").mkdir(exist_ok=True)
    return env


def commands():
    py = APP / "venv" / "bin" / "python"
    # The service finds its kit (and .env) next to itself, so run the copy on /data.
    svc = KIT / "cpu-box" / "cloud_server_service.py"
    binary = APP / "bin" / "osminiai"
    cmds = {
        "router": [str(py), str(svc), "router"],
        "agents": [str(binary), "serve", "--bind", f"127.0.0.1:{AGENT_PORT}", "--home", str(HOME), "--no-update-check", "--no-mini"],
        "worker": [str(py), str(svc), "worker"],
    }
    return cmds


def start(name):
    cmds = commands()
    if name == "tailnet":
        return start_tailnet()
    cmd = cmds[name]
    out = open(LOGS / f"{name}.log", "ab")
    p = subprocess.Popen(cmd, stdout=out, stderr=subprocess.STDOUT, env=base_env(), cwd=str(KIT), start_new_session=True)
    procs[name] = p
    log(f"started {name} (pid {p.pid})")


def tailnet_enabled():
    if os.environ.get("OSMINIAI_TAILNET", "").strip().lower() in ("off", "0", "false"):
        return False
    return True


def start_tailnet():
    helper = APP / "bin" / "osminiai-tailnet"
    d = HOME / "tailnet"
    d.mkdir(parents=True, exist_ok=True)
    (d / "enabled").write_text("1")
    out = open(LOGS / "tailnet.log", "ab")
    cmd = [str(helper), "--state", str(d / "state"), "--status", str(d / "status.json"),
           "--forward", f"127.0.0.1:{FEED_PORT}", "--listen-port", str(FEED_PORT),
           "--hostname", os.environ.get("OSMINIAI_TAILNET_NAME", "osminiai-container"),
           "--parent-pid", str(os.getpid())]
    p = subprocess.Popen(cmd, stdout=out, stderr=subprocess.STDOUT, env=base_env(), start_new_session=True)
    procs["tailnet"] = p
    log(f"started tailnet helper (pid {p.pid}); sign in with the link in {d / 'status.json'} if asked")


def stop_one(name, timeout=10):
    p = procs.get(name)
    if not p or p.poll() is not None:
        return
    try:
        os.killpg(p.pid, signal.SIGTERM)
    except Exception:
        p.terminate()
    try:
        p.wait(timeout)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except Exception:
            p.kill()


def wanted():
    names = ["router", "agents", "worker"]
    if tailnet_enabled():
        names.append("tailnet")
    return names


def write_status():
    st = {"supervisor_pid": os.getpid(), "uptime_s": int(time.time() - started_at), "services": {}}
    for name in ["router", "agents", "worker", "tailnet"]:
        p = procs.get(name)
        st["services"][name] = {
            "running": bool(p and p.poll() is None),
            "pid": p.pid if p else None,
            "restarts": restarts.get(name, 0),
        }
    ts = HOME / "tailnet" / "status.json"
    try:
        t = json.loads(ts.read_text())
        st["tailnet"] = {"state": t.get("state"), "needs_login": bool(t.get("auth_url"))}
    except Exception:
        pass
    tmp = CONTROL / ".status.tmp"
    tmp.write_text(json.dumps(st, indent=1))
    tmp.replace(CONTROL / "status.json")
    # Copy logs where the link control endpoint reads them.
    for f in LOGS.glob("*.log"):
        try:
            data = f.read_bytes()[-20000:]
            (CONTROL / "logs" / f.name).write_bytes(data)
        except Exception:
            pass



def private_write(path, text):
    """Write a pairing file the app owner can read through the host's file view or SFTP.

    The host may read /data as a different user than the container's osminiai user
    (uid 10001), and a 0600 file would then be unreadable. 0644 lets any reader of
    the app's own data folder read it. The folder is not served over the network:
    the public port answers only /health. Other secrets (/data/home, .env) stay 0600/0700.
    """
    tmp = path.with_name("." + path.name + ".tmp")
    tmp.write_text(text)
    os.chmod(tmp, 0o644)
    tmp.replace(path)


def b64url(s):
    import base64
    return base64.urlsafe_b64encode(s.encode()).decode().rstrip("=")


pairing_state = {"auth": None, "ip": None, "code": None}


def update_pairing_files():
    """Write easy-to-find files in /data: the Tailscale sign-in link and a ready link code.
    Never writes the link key or sign-in link to logs or /health."""
    binary = APP / "bin" / "osminiai"
    try:
        st = json.loads((HOME / "tailnet" / "status.json").read_text())
    except Exception:
        st = {}
    auth = st.get("auth_url") or ""
    ip = st.get("ip4") or ""
    signin = DATA / "TAILSCALE-SIGN-IN.txt"
    if not tailnet_enabled():
        text = ("The private Tailscale link is turned off.\n"
                "To turn it on, remove the variable OSMINIAI_TAILNET=off from this app (or set OSMINIAI_TAILNET=on) and restart it.\n")
    elif auth:
        text = ("Sign in to Tailscale for this server:\n\n" + auth + "\n\n"
                "Open that link in your browser and sign in to your own Tailscale account.\n"
                "Then open LINK-CODE.txt in this folder to connect your PC.\n")
    elif ip:
        text = "Tailscale is signed in. This server's private address is " + ip + ".\nOpen LINK-CODE.txt in this folder to connect your PC.\n"
    else:
        text = "Tailscale is starting. This file will show the sign-in link in a moment.\n"
    if pairing_state["auth"] != (auth, ip, tailnet_enabled()):
        private_write(signin, text)
        pairing_state["auth"] = (auth, ip, tailnet_enabled())
    code_file = DATA / "LINK-CODE.txt"
    if ip.startswith("100."):
        if pairing_state["ip"] != ip or not code_file.exists():
            subprocess.run([str(binary), "--home", str(HOME), "servers", "link-code", "--json"],
                           env=base_env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            try:
                code = (HOME / "servers" / "link-code.txt").read_text().strip()
            except Exception:
                code = ""
            key = code.rsplit(".", 1)[-1] if code.startswith("osmlink1.") else ""
            if key:
                url = f"http://{ip}:{FEED_PORT}"
                ready = f"osmlink1.{b64url(url)}.{key}"
                private_write(code_file, ready + "\n")
                pairing_state["ip"] = ip
                log("wrote the ready link code to /data/LINK-CODE.txt (not shown here)")
    elif not code_file.exists():
        private_write(code_file, "Not ready yet. Sign in to Tailscale first (see TAILSCALE-SIGN-IN.txt in this folder).\n")


def apply_control_env():
    v = os.environ.get("OSMINIAI_ALLOW_CONTROL", "").strip().lower()
    if v in ("1", "on", "true", "yes", "0", "off", "false", "no"):
        state = "on" if v in ("1", "on", "true", "yes") else "off"
        subprocess.run([str(APP / "bin" / "osminiai"), "--home", str(HOME), "servers", "allow-control", state, "--json"],
                       env=base_env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        log(f"remote control set to {state} by OSMINIAI_ALLOW_CONTROL")


def handle_request():
    req = CONTROL / "request.json"
    if not req.exists():
        return
    try:
        r = json.loads(req.read_text())
    except Exception:
        r = {}
    req.unlink(missing_ok=True)
    action = r.get("action", "")
    targets = {"restart": ["router", "agents", "worker"], "restart-agents": ["agents"],
               "restart-router": ["router"], "restart-worker": ["worker"]}.get(action)
    if not targets:
        return
    log(f"control request: {action}")
    with lock:
        for t in targets:
            stop_one(t)
            restarts[t] = restarts.get(t, 0) + 1
            start(t)
    (CONTROL / "last-request.json").write_text(json.dumps({"id": r.get("id"), "action": action, "done_at": time.time()}))


class Health(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.split("?")[0] not in ("/health", "/"):
            self.send_response(404)
            self.end_headers()
            return
        ok = all(procs.get(n) and procs[n].poll() is None for n in ("router", "agents", "worker"))
        body = json.dumps({"ok": ok, "service": "osminiai"}).encode()
        self.send_response(200 if ok else 503)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


def drop_privileges():
    """Start as root only long enough to make /data writable, then run as the osminiai user."""
    if os.geteuid() != 0 or os.environ.get("OSMINIAI_RUN_AS_ROOT") == "1":
        return
    try:
        import pwd
        pw = pwd.getpwnam("osminiai")
    except Exception:
        return
    DATA.mkdir(parents=True, exist_ok=True)
    subprocess.run(["chown", "-R", f"{pw.pw_uid}:{pw.pw_gid}", str(DATA)])
    os.environ["HOME"] = pw.pw_dir
    # The login note for AI tools lives in /etc/profile.d, which only root can write.
    note_dir = Path("/etc/profile.d")
    if note_dir.is_dir():
        try:
            os.chown(note_dir, pw.pw_uid, pw.pw_gid)
        except Exception:
            pass
    try:
        os.setgroups([])
        os.setgid(pw.pw_gid)
        os.setuid(pw.pw_uid)
        probe = DATA / ".write-test"
        probe.write_text("ok")
        probe.unlink()
        print("[supervisor] running as user osminiai", flush=True)
    except Exception as e:
        print(f"[supervisor] could not run as user osminiai ({type(e).__name__}); staying as root", flush=True)


def main():
    drop_privileges()
    prepare_data()
    env = base_env()
    binary = APP / "bin" / "osminiai"
    # Guides for any AI that works in this container.
    subprocess.run([str(binary), "--home", str(HOME), "servers", "guides", "--yes", "--workspace", str(DATA), "--json"],
                   env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    subprocess.run([str(binary), "--home", str(HOME), "servers", "name", "--role", "altare", "--json"],
                   env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for s in (signal.SIGTERM, signal.SIGINT):
        signal.signal(s, lambda *a: stopping.set())
    health = ThreadingHTTPServer(("0.0.0.0", HEALTH_PORT), Health)
    threading.Thread(target=health.serve_forever, daemon=True).start()
    apply_control_env()
    log(f"health endpoint on port {HEALTH_PORT} (/health only)")
    with lock:
        for n in wanted():
            start(n)
    last_start = {}
    while not stopping.is_set():
        with lock:
            for n in wanted():
                p = procs.get(n)
                if p is None or p.poll() is not None:
                    if p is not None:
                        restarts[n] = restarts.get(n, 0) + 1
                        log(f"{n} stopped (exit {p.returncode}); restarting (restart #{restarts[n]})")
                    # Back off if it keeps dying.
                    time.sleep(min(10, restarts.get(n, 0)))
                    start(n)
                    last_start[n] = time.time()
            handle_request()
        write_status()
        try:
            update_pairing_files()
        except Exception as e:
            log(f"could not update pairing files: {type(e).__name__}")
        stopping.wait(2)
    log("stopping")
    with lock:
        for n in ["tailnet", "worker", "agents", "router"]:
            stop_one(n)
    write_status()
    log("stopped")


if __name__ == "__main__":
    sys.exit(main())
