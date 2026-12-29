#!/usr/bin/env python3
"""Background services for the OSminiAI free cloud server.

  cloud_server_service.py router   cloud-only switchboard (LiteLLM) on 127.0.0.1
  cloud_server_service.py agents   OSminiAI dashboard/agent server on 127.0.0.1
  cloud_server_service.py worker   runs queued agent jobs, even while your PC is off

Never prints keys. Everything listens on 127.0.0.1 only.
"""
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

KIT = Path(__file__).resolve().parent.parent
ROOT = KIT.parent
HOME = ROOT / "home"
JOBS = HOME / "cloud-jobs"
AGENT_PORT = int(os.environ.get("OSMINIAI_CLOUD_AGENT_PORT", "7430"))
LOCAL_HOSTS = {"127.0.0.1", "localhost", "::1", "[::1]"}


def read_env(path):
    env = {}
    if not path.exists():
        return env
    for line in path.read_text(encoding="utf-8-sig").splitlines():
        m = re.fullmatch(r"\s*(?:export\s+)?(\w+)\s*=\s*(.*)", line)
        if not m:
            continue
        key, value = m.groups()
        if value.startswith(('"', "'")):
            value = value[1:].partition(value[0])[0]
        else:
            value = re.split(r"(?:^|\s)#", value)[0]
        env[key] = value.strip()
    return env


def router_port():
    try:
        return int((ROOT / "run" / "router-port").read_text().strip())
    except Exception:
        return 4000


def cloud_config(env):
    """Cloud copy of the switchboard config: private lane removed, only lanes with a key kept."""
    import yaml
    cfg = yaml.safe_load((KIT / "router" / "litellm_config.yaml").read_text(encoding="utf-8"))
    rows = []
    for row in cfg.get("model_list", []):
        if row.get("model_name") in ("local-private", "cloud-burst"):
            continue
        params = row.get("litellm_params", {})
        # Older templates may still reference a rented GPU under another name.
        base = str(params.get("api_base", ""))
        if "modal" in base.lower() or "modal" in env.get(base.removeprefix("os.environ/"), "").lower():
            continue
        if "ollama" in str(params.get("model", "")) or "11434" in base:
            continue
        needed = [v.split("/", 1)[1] for v in params.values() if isinstance(v, str) and v.startswith("os.environ/")]
        if all(env.get(n) for n in needed):
            rows.append(row)
    groups = {r["model_name"] for r in rows}
    cfg["model_list"] = rows
    cfg.setdefault("general_settings", {})["disable_model_info_refresh"] = True
    settings = cfg.setdefault("litellm_settings", {})
    kept = []
    for rule in settings.get("fallbacks", []) or []:
        for src, targets in rule.items():
            if src != "local-private" and src in groups and set(targets) <= groups:
                kept.append({src: targets})
    settings["fallbacks"] = kept
    return cfg, groups


def run_router(port):
    env = read_env(KIT / ".env")
    for k in ("LOCAL_OLLAMA_MODEL", "OLLAMA_API_BASE"):
        env.pop(k, None)
        os.environ.pop(k, None)
    key = env.get("LITELLM_MASTER_KEY", "")
    if not key or key == "change-me-to-a-long-random-string":
        sys.exit("The switchboard password is missing. Run setup-ubuntu-arm.sh again.")
    cfg, groups = cloud_config(env)
    out = KIT / "router" / ".litellm_config.cloud.yaml"
    import yaml
    out.write_text(yaml.safe_dump(cfg, sort_keys=False), encoding="utf-8")
    os.chmod(out, 0o600)
    for name, value in env.items():
        os.environ[name] = value
    litellm = KIT / ".venv" / "bin" / "python"
    print(f"Cloud switchboard on 127.0.0.1:{port}; lanes ready: {', '.join(sorted(groups)) or 'none (add a cloud key)'}", flush=True)
    boot = "import sys; sys.argv[0] = 'litellm'; from litellm_cli.main import proxy_server; proxy_server()"
    os.execv(str(litellm), [str(litellm), "-c", boot, "--config", str(out), "--host", "127.0.0.1", "--port", str(port)])


def run_agents():
    binary = ROOT / "bin" / "osminiai"
    if not binary.exists():
        sys.exit("The OSminiAI program is not installed on this server.")
    HOME.mkdir(parents=True, exist_ok=True)
    marker = HOME / "cloud-server"
    marker.mkdir(exist_ok=True)
    role = marker / "role.json"
    if not role.exists():
        role.write_text(json.dumps({"role": "cloud-server"}), encoding="utf-8")
    env = read_env(KIT / ".env")
    os.environ["OSMINIAI_HOME"] = str(HOME)
    os.environ["OSMINIAI_AUTOSTART_FREE_STACK"] = "0"
    os.environ["OSMINIAI_NO_UPDATE"] = "1"
    os.environ["OSMINIAI_NO_COMPANION"] = "1"
    os.environ["OSMINIAI_NO_MINI"] = "1"
    if env.get("LITELLM_MASTER_KEY"):
        os.environ["LITELLM_MASTER_KEY"] = env["LITELLM_MASTER_KEY"]
    os.chdir(ROOT)
    args = [str(binary), "serve", "--bind", f"127.0.0.1:{AGENT_PORT}", "--home", str(HOME), "--no-update-check", "--no-mini"]
    os.execv(str(binary), args)


def api(method, path, body=None, timeout=300):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(f"http://127.0.0.1:{AGENT_PORT}{path}", data=data, method=method,
                                 headers={"Content-Type": "application/json"})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(req, timeout=timeout) as r:
            return r.status, json.loads(r.read() or b"{}")
    except urllib.error.HTTPError as e:
        try:
            return e.code, json.loads(e.read() or b"{}")
        except Exception:
            return e.code, {}


def placement():
    try:
        return json.loads((HOME / "cloud-server" / "placement.json").read_text(encoding="utf-8"))
    except Exception:
        return {"agents": {}}


def process_job(path):
    try:
        job = json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        return
    if job.get("state") not in (None, "queued"):
        return
    agent_id = str(job.get("agent_id", ""))
    result = {"id": job.get("id", path.stem), "agent_id": agent_id, "agent": job.get("agent", ""),
              "message": job.get("message", ""), "queued_at": job.get("queued_at")}
    placed = placement().get("agents", {}).get(agent_id)
    if not placed or placed.get("state") != "on-server":
        result.update(state="refused", error="This agent is not moved to the cloud server.")
    else:
        job["state"] = "running"
        path.write_text(json.dumps(job), encoding="utf-8")
        try:
            code, data = api("POST", f"/api/agents/{agent_id}/chat", {"message": job.get("message", "")})
        except Exception as e:
            code, data = 0, {"error": type(e).__name__}
        if code == 200:
            result.update(state="done", reply=data.get("reply", ""), tool_steps=data.get("tool_steps", []))
            if data.get("pending_approval"):
                result.update(state="waiting-approval", note="The agent asked for approval. Approve it in the cloud dashboard.")
        else:
            result.update(state="failed", error=data.get("error", f"HTTP {code}"))
    result["finished_at"] = time.strftime("%Y-%m-%dT%H:%M:%S%z")
    done = JOBS / "done"
    done.mkdir(parents=True, exist_ok=True)
    tmp = done / (path.stem + ".tmp")
    tmp.write_text(json.dumps(result, indent=1), encoding="utf-8")
    tmp.replace(done / path.name)
    path.unlink(missing_ok=True)
    print(f"job {result['id']}: {result['state']}", flush=True)


def run_worker():
    for sub in ("queued", "done"):
        (JOBS / sub).mkdir(parents=True, exist_ok=True)
    # Jobs interrupted by a restart go back in the queue.
    print("Cloud job worker started.", flush=True)
    while True:
        for path in sorted((JOBS / "queued").glob("*.json")):
            process_job(path)
        time.sleep(3)


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    cmd = sys.argv[1]
    if cmd == "router":
        port = router_port()
        if "--port" in sys.argv:
            port = int(sys.argv[sys.argv.index("--port") + 1])
        run_router(port)
    elif cmd == "agents":
        run_agents()
    elif cmd == "worker":
        run_worker()
    elif cmd == "cloud-config":
        cfg, groups = cloud_config(read_env(KIT / ".env"))
        print(json.dumps({"lanes": sorted(groups), "models": [r["model_name"] for r in cfg["model_list"]]}))
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
