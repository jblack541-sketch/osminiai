#!/usr/bin/env python3
"""Set up and manage the OSminiAI free cloud server from your PC.

Plain commands (run inside the free-ai-stack folder):

  python3 cpu-box/cloud-server.py prepare
      Make a sign-in key for the server and show the PUBLIC half to paste into Oracle.
  python3 cpu-box/cloud-server.py install --address <server ip> [--user ubuntu] --yes
      Copy the kit and OSminiAI to the server, set it up, start it and test it.
  python3 cpu-box/cloud-server.py status | test | stop | start | logs
  python3 cpu-box/cloud-server.py open
      Open a private tunnel so your browser can use the cloud dashboard.
  python3 cpu-box/cloud-server.py agents
      List your agents and say which ones may move to the server.
  python3 cpu-box/cloud-server.py move --agent "<name>" --yes
  python3 cpu-box/cloud-server.py bring-back --agent "<name>" --yes
  python3 cpu-box/cloud-server.py jobs [--agent "<name>"]
  python3 cpu-box/cloud-server.py queue --agent "<name>" --message "<job>"
  python3 cpu-box/cloud-server.py keep-here --agent "<name>"      mark an agent as private / stays on this PC
  python3 cpu-box/cloud-server.py remove --yes
      Remove OSminiAI from the server. Agents that were there come back to this PC.

Keys are never printed. Nothing here creates cloud accounts or spends money.
"""
import argparse
import json
import os
import platform
import shutil
import socket
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path

KIT = Path(__file__).resolve().parent.parent
STATE_DIR_NAME = "cloud-server"
REMOTE_DIR = "osminiai-cloud"
LOCAL_AGENT_PORT = 7431     # PC end of the tunnel to the cloud agents dashboard
LOCAL_ROUTER_PORT = 4001    # PC end of the tunnel to the cloud switchboard
REMOTE_AGENT_PORT = 7430
EXCLUDE = {".env", ".venv", "outputs", "__pycache__", ".git", "bin"}


def say(msg=""):
    print(msg, flush=True)


def die(msg, code=1):
    say("STOP: " + msg)
    sys.exit(code)


def pc_home(args):
    if args.home:
        return Path(args.home).expanduser().resolve()
    if os.environ.get("OSMINIAI_HOME"):
        return Path(os.environ["OSMINIAI_HOME"]).expanduser().resolve()
    for cand in (Path.home() / ".osminiai", KIT.parent / ".osminiai"):
        if (cand / "agents").exists():
            return cand
    return Path.home() / ".osminiai"


def state_dir(home):
    d = home / STATE_DIR_NAME
    d.mkdir(parents=True, exist_ok=True)
    try:
        os.chmod(d, 0o700)
    except OSError:
        pass
    return d


def load_json(path, default):
    try:
        return json.loads(Path(path).read_text(encoding="utf-8"))
    except Exception:
        return default


def save_json(path, data, mode=0o600):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(data, indent=1), encoding="utf-8")
    os.chmod(tmp, mode)
    tmp.replace(path)


def settings(home):
    return load_json(state_dir(home) / "settings.json", {})


# ---------------------------------------------------------------- transport
class Remote:
    """Talks to the server over SSH with a key, or to a local test folder."""

    def __init__(self, home, cfg):
        self.home = home
        self.cfg = cfg
        self.local = cfg.get("transport") == "local"
        if self.local:
            self.root = Path(cfg["local_root"])
        else:
            self.address = cfg.get("address")
            self.user = cfg.get("user", "ubuntu")
            self.key = Path(cfg.get("key", state_dir(home) / "id_ed25519"))

    def ssh_base(self):
        known = state_dir(self.home) / "known_hosts"
        return ["ssh", "-i", str(self.key), "-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes",
                "-o", "PasswordAuthentication=no", "-o", "StrictHostKeyChecking=accept-new",
                "-o", "UserKnownHostsFile=" + str(known), "-o", "ConnectTimeout=15"]

    def target(self):
        return f"{self.user}@{self.address}"

    def run(self, command, check=True, capture=True, input_bytes=None):
        if self.local:
            argv = ["bash", "-c", command]
            env = dict(os.environ, HOME=str(self.root), OSMINIAI_CLOUD_NO_SYSTEMD=os.environ.get("OSMINIAI_CLOUD_NO_SYSTEMD", "1"))
            p = subprocess.run(argv, capture_output=capture, input=input_bytes, env=env)
        else:
            p = subprocess.run(self.ssh_base() + [self.target(), command], capture_output=capture, input=input_bytes)
        if check and p.returncode != 0:
            err = (p.stderr or b"").decode(errors="replace").strip()
            if "Permission denied" in err or "Host key verification failed" in err:
                die("The server did not accept the sign-in key. Check that the PUBLIC key from 'prepare' was pasted when the server was created, and that the user name is right (usually ubuntu).")
            if "Connection timed out" in err or "No route" in err or "Could not resolve" in err:
                die("Could not reach the server. Check the address, and that Oracle's firewall allows SSH (port 22).")
            die(f"The server command failed: {err[-600:]}")
        return p

    def path(self, rel):
        return f"$HOME/{REMOTE_DIR}/{rel}" if rel else f"$HOME/{REMOTE_DIR}"

    def upload_dir_as_tar(self, tar_path, rel):
        if self.local:
            dest = self.root / REMOTE_DIR / rel
            dest.mkdir(parents=True, exist_ok=True)
            with tarfile.open(tar_path) as t:
                t.extractall(dest, filter="data")
        else:
            with open(tar_path, "rb") as f:
                self.run(f"mkdir -p {self.path(rel)} && tar -xzf - -C {self.path(rel)}", input_bytes=f.read())

    def upload_file(self, local, rel, mode="600"):
        if self.local:
            dest = self.root / REMOTE_DIR / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(local, dest)
            os.chmod(dest, int(mode, 8))
        else:
            with open(local, "rb") as f:
                self.run(f"mkdir -p $(dirname {self.path(rel)}) && cat > {self.path(rel)} && chmod {mode} {self.path(rel)}", input_bytes=f.read())

    def put_json(self, data, rel):
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as f:
            json.dump(data, f)
            name = f.name
        try:
            self.upload_file(name, rel)
        finally:
            os.unlink(name)

    def get_json(self, rel, default=None):
        if self.local:
            return load_json(self.root / REMOTE_DIR / rel, default)
        p = self.run(f"cat {self.path(rel)} 2>/dev/null || true", check=False)
        try:
            return json.loads(p.stdout.decode())
        except Exception:
            return default

    def download(self, rel, local):
        if self.local:
            src = self.root / REMOTE_DIR / rel
            if not src.exists():
                return False
            Path(local).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(src, local)
            return True
        p = self.run(f"cat {self.path(rel)}", check=False)
        if p.returncode != 0 or not p.stdout:
            return False
        Path(local).parent.mkdir(parents=True, exist_ok=True)
        Path(local).write_bytes(p.stdout)
        return True

    def ctl(self, args, check=False):
        return self.run(f"bash {self.path('free-ai-stack/cpu-box/cloud-server-ctl.sh')} {args}", check=check)


def remote_for(home):
    cfg = settings(home)
    if not cfg.get("transport") and not cfg.get("address"):
        die("No cloud server is set up yet. Run 'install' first.")
    if cfg.get("transport") != "local":
        key = Path(cfg.get("key", state_dir(home) / "id_ed25519"))
        if not key.exists():
            die(f"The sign-in key is missing ({key}). Use --key <path> if it is stored elsewhere, or restore it from your backup. Do not make a new key for an existing server.")
        if not shutil.which("ssh"):
            die("SSH is not installed on this PC. On Windows, turn on 'OpenSSH Client' in Optional features.")
    return Remote(home, cfg)


# ---------------------------------------------------------------- commands
def cmd_prepare(args, home):
    d = state_dir(home)
    key = d / "id_ed25519"
    if not shutil.which("ssh-keygen"):
        die("ssh-keygen is missing. On Windows, turn on 'OpenSSH Client' in Optional features.")
    if key.exists():
        say("A sign-in key for the cloud server already exists; keeping it.")
    else:
        subprocess.run(["ssh-keygen", "-t", "ed25519", "-N", "", "-C", "osminiai-cloud-server", "-f", str(key), "-q"], check=True)
        say("Made a new sign-in key for the cloud server.")
    try:
        os.chmod(key, 0o600)
    except OSError:
        pass
    pub = (d / "id_ed25519.pub").read_text().strip()
    say("")
    say("PUBLIC key (safe to share). Paste it into Oracle when it asks for an SSH key:")
    say(pub)
    say("")
    say(f"The private half stays on this PC in {key}. Never paste it anywhere or send it in chat.")


def kit_tar():
    fd, name = tempfile.mkstemp(suffix=".tar.gz")
    os.close(fd)
    with tarfile.open(name, "w:gz") as t:
        for item in sorted(KIT.iterdir()):
            if item.name in EXCLUDE or (item.name.startswith(".env") and item.name != ".env.example") or item.name.startswith(".litellm"):
                continue
            t.add(item, arcname=item.name, filter=lambda ti: None if (set(Path(ti.name).parts) & EXCLUDE or Path(ti.name).name.startswith(".env") and not ti.name.endswith(".env.example") or ti.name.endswith(".runtime.yaml") or ti.name.endswith(".cloud.yaml")) else ti)
    return name


RELEASE_DOWNLOADS = "https://github.com/jblack541-sketch/osminiai/releases/download"
RELEASE_BUNDLE_ITEMS = (
    "osminiai",
    "osminiai-tailnet",
    "osminibrowser",
    "vrooom",
    "skills",
    "adapters.json",
    "THIRD_PARTY_NOTICES",
    "LICENSE",
    "COMMERCIAL-LICENSE.md",
    "README.md",
    "BENCHMARKS.md",
)


def _validate_release_archive(archive_path, expected_top=None):
    """Ensure a release tar.gz is safe to extract and contains the osminiai program."""
    with tarfile.open(archive_path, "r:gz") as tar:
        members = tar.getmembers()
        if not members:
            raise tarfile.TarError("release archive is empty")
        found_bin = False
        for m in members:
            p = Path(m.name)
            if p.is_absolute() or ".." in p.parts:
                raise tarfile.TarError(f"unsafe path in release archive: {m.name}")
            if m.issym() or m.islnk():
                link_p = Path(m.linkname)
                if link_p.is_absolute() or ".." in link_p.parts:
                    raise tarfile.TarError(f"unsafe link in release archive: {m.name} -> {m.linkname}")
            parts = [part for part in p.parts if part not in ("", ".")]
            if expected_top:
                if parts == [expected_top, "osminiai"] and m.isfile():
                    found_bin = True
            else:
                if ((len(parts) == 1 and parts[0] == "osminiai") or (len(parts) == 2 and parts[1] == "osminiai")) and m.isfile():
                    found_bin = True
        if not found_bin:
            raise tarfile.TarError("release archive does not contain an osminiai executable")


def download_release_archive(arch, say):
    """Download the full official Linux release archive for this processor type and check its SHA-256.

    Returns (archive_path, sha256_hex) or (None, None) if it could not be downloaded or verified.
    The archive includes osminiai, osminibrowser/, vrooom/, osminiai-tailnet, and bundled skills/.
    """
    import hashlib
    asset_arch = {"aarch64": "linux-arm64", "x86_64": "linux-x86_64"}.get(arch)
    if not asset_arch:
        return None, None
    version = os.environ.get("OSMINIAI_VERSION", "").strip().lstrip("vV")
    release_base = os.environ.get("OSMINIAI_RELEASE_BASE", RELEASE_DOWNLOADS).rstrip("/")
    try:
        if not version:
            req = urllib.request.Request("https://github.com/jblack541-sketch/osminiai/releases/latest", method="HEAD")
            with urllib.request.urlopen(req, timeout=30) as resp:
                final = resp.geturl()
            if "/tag/v" not in final:
                return None, None
            version = final.rsplit("/tag/v", 1)[1].strip("/")
        if not version or any(c not in "0123456789." for c in version):
            return None, None
        name = f"osminiai-v{version}-{asset_arch}"
        asset = name + ".tar.gz"
        base = f"{release_base}/v{version}"
        with urllib.request.urlopen(f"{base}/SHA256SUMS.txt", timeout=60) as resp:
            sums = resp.read().decode("utf-8", "replace")
        expected = ""
        for line in sums.splitlines():
            parts = line.split()
            if len(parts) >= 2 and parts[1].lstrip("*").removeprefix("./") == asset:
                expected = parts[0].lower()
                break
        if len(expected) != 64:
            say(f"NOTE: release v{version} has no checksum for {asset}.")
            return None, None
        folder = Path(tempfile.mkdtemp(prefix="osminiai-release-"))
        archive = folder / asset
        with urllib.request.urlopen(f"{base}/{asset}", timeout=300) as resp, open(archive, "wb") as out:
            shutil.copyfileobj(resp, out)
        actual = hashlib.sha256(archive.read_bytes()).hexdigest()
        if actual != expected:
            say(f"NOTE: {asset} did not match its published checksum; not using it.")
            return None, None
        _validate_release_archive(archive, expected_top=name)
        say(f"Downloaded the official OSminiAI v{version} release bundle for {asset_arch}; checksum matches SHA256SUMS.txt.")
        return archive, actual
    except (urllib.error.URLError, OSError, KeyError, tarfile.TarError) as e:
        say(f"NOTE: could not download the official OSminiAI release bundle ({e}).")
        return None, None


def download_release_binary(arch, say):
    """Compatibility wrapper: download the release archive and extract just the osminiai binary."""
    archive, _ = download_release_archive(arch, say)
    if not archive:
        return None
    try:
        folder = archive.parent
        top = archive.name.removesuffix(".tar.gz")
        with tarfile.open(archive, "r:gz") as tar:
            member = tar.getmember(f"{top}/osminiai")
            src = tar.extractfile(member)
            binary = folder / "osminiai"
            with open(binary, "wb") as out:
                shutil.copyfileobj(src, out)
        binary.chmod(0o700)
        return binary
    except (OSError, KeyError, tarfile.TarError):
        return None


def find_release_archive(args, arch):
    asset_arch = {"aarch64": "linux-arm64", "x86_64": "linux-x86_64"}.get(arch)
    if getattr(args, "archive", None):
        return Path(args.archive)
    if args.binary and str(args.binary).endswith(".tar.gz"):
        return Path(args.binary)
    if not asset_arch:
        return None
    for folder in (KIT / "cpu-box" / "bin", KIT.parent):
        if not folder.is_dir():
            continue
        matches = sorted(folder.glob(f"osminiai-v*-{asset_arch}.tar.gz"))
        if matches:
            return matches[-1]
    return None


def pack_release_dir_for_binary(binary_path):
    """If binary_path lives inside an unpacked release directory, pack its bundle items into a tar.gz."""
    parent = Path(binary_path).resolve().parent
    sibling_markers = ("osminibrowser", "vrooom", "osminiai-tailnet", "skills", "adapters.json")
    if not any((parent / m).exists() for m in sibling_markers):
        return None
    fd, name = tempfile.mkstemp(prefix="osminiai-bundle-", suffix=".tar.gz")
    os.close(fd)
    with tarfile.open(name, "w:gz") as t:
        t.add(binary_path, arcname="osminiai-bundle/osminiai")
        for item in RELEASE_BUNDLE_ITEMS:
            if item == "osminiai":
                continue
            p = parent / item
            if p.exists():
                t.add(p, arcname=f"osminiai-bundle/{item}")
    return Path(name)


def find_binary(args, arch):
    if args.binary:
        return Path(args.binary)
    names = {"aarch64": ["osminiai-linux-arm64", "osminiai-aarch64"], "x86_64": ["osminiai-linux-x86_64", "osminiai"]}
    for folder in (KIT / "cpu-box" / "bin", KIT.parent):
        for n in names.get(arch, []):
            if (folder / n).is_file():
                return folder / n
    if platform.system() == "Linux" and platform.machine() == arch:
        exe = shutil.which("osminiai")
        if exe:
            return Path(exe)
    return None


def cmd_install(args, home):
    d = state_dir(home)
    cfg = settings(home)
    if args.local_root:
        cfg.update(transport="local", local_root=str(Path(args.local_root).resolve()))
        Path(cfg["local_root"]).mkdir(parents=True, exist_ok=True)
    else:
        if not args.address and not cfg.get("address"):
            die("Give the server address: --address <public IP shown in Oracle>")
        if args.address:
            cfg["address"] = args.address
        cfg["user"] = args.user or cfg.get("user", "ubuntu")
        cfg["transport"] = "ssh"
        if args.key:
            cfg["key"] = str(Path(args.key).expanduser().resolve())
        cfg.setdefault("key", str(d / "id_ed25519"))
        if not Path(cfg["key"]).exists():
            die("No sign-in key yet. Run 'prepare' first.")
    if not args.yes:
        die("Installing changes the cloud server. Check the details, then add --yes.", 2)
    save_json(d / "settings.json", cfg)
    r = Remote(home, cfg)
    r.run("echo connected")
    arch = r.run("uname -m").stdout.decode().strip()
    say(f"Connected. Server processor type: {arch}")
    tar = kit_tar()
    try:
        r.upload_dir_as_tar(tar, "free-ai-stack")
    finally:
        os.unlink(tar)
    say("Copied a clean kit to the server (no settings, keys or private files).")
    import hashlib
    archive = None
    temp_archive = False
    if getattr(args, "archive", None) or (args.binary and str(args.binary).endswith(".tar.gz")):
        archive = find_release_archive(args, arch)
    elif not args.binary:
        archive = find_release_archive(args, arch)
        if not (archive and archive.is_file()) and not args.no_download:
            archive, _ = download_release_archive(arch, say)
            if archive:
                temp_archive = True
    binary = None if (archive and archive.is_file()) else find_binary(args, arch)
    if not (archive and archive.is_file()) and binary and binary.is_file():
        packed = pack_release_dir_for_binary(binary)
        if packed:
            archive = packed
            temp_archive = True
    if archive and archive.is_file():
        try:
            _validate_release_archive(archive)
            digest = hashlib.sha256(archive.read_bytes()).hexdigest()
            r.upload_file(archive, "incoming/osminiai-release.tar.gz", "600")
            with tempfile.NamedTemporaryFile("w", delete=False) as f:
                f.write(f"{digest}  osminiai-release.tar.gz\n")
            r.upload_file(f.name, "incoming/osminiai-release.tar.gz.sha256")
            os.unlink(f.name)
            say(f"Sent the full OSminiAI release bundle for {arch} (program, browser, VROOOM, Tailscale helper, and bundled skills).")
        finally:
            if temp_archive and archive.exists():
                archive.unlink(missing_ok=True)
    elif binary and binary.is_file():
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        r.upload_file(binary, "incoming/osminiai", "700")
        with tempfile.NamedTemporaryFile("w", delete=False) as f:
            f.write(f"{digest}  osminiai\n")
        r.upload_file(f.name, "incoming/osminiai.sha256")
        os.unlink(f.name)
        say(f"Sent the OSminiAI program for {arch}.")
    else:
        say(f"NOTE: no OSminiAI release bundle or program for {arch} was found, so only the switchboard will be installed.")
        if arch == "aarch64":
            say("      Oracle's free Arm server needs the Linux Arm release of OSminiAI (osminiai-v*-linux-arm64.tar.gz).")
    # Cloud keys: copy only cloud provider keys from this PC's kit .env, never private settings.
    local_env = KIT / ".env"
    if local_env.exists() and args.copy_keys:
        keep = ("GEMINI_API_KEY", "NVIDIA_NIM_API_KEY", "OPENROUTER_API_KEY", "GROQ_API_KEY")
        lines = []
        for line in local_env.read_text(encoding="utf-8-sig").splitlines():
            k = line.split("=", 1)[0].strip().removeprefix("export ").strip()
            if k in keep and line.split("=", 1)[-1].strip():
                lines.append(line)
        if lines:
            remote_env = r.run(f"cat {r.path('free-ai-stack/.env')} 2>/dev/null || true", check=False).stdout.decode()
            merged = remote_env
            for line in lines:
                k = line.split("=", 1)[0].strip()
                existing = [l for l in merged.splitlines() if l.split("=", 1)[0].strip() == k and l.split("=", 1)[-1].strip()]
                if not existing:
                    merged = "\n".join(l for l in merged.splitlines() if l.split("=", 1)[0].strip() != k)
                    merged = merged.rstrip("\n") + "\n" + line + "\n"
            with tempfile.NamedTemporaryFile("w", delete=False) as f:
                f.write(merged)
            r.upload_file(f.name, "free-ai-stack/.env", "600")
            os.unlink(f.name)
            say(f"Copied {len(lines)} cloud AI key(s) straight to the server's private settings (not shown).")
    elif args.copy_keys and not local_env.exists():
        say("--copy-keys was given, but this PC has no free-ai-stack/.env, so no cloud AI keys were copied.")
    elif local_env.exists() and not args.copy_keys:
        say("Cloud AI keys were NOT copied. Add --copy-keys only after the owner says yes.")
    flags = "--no-systemd" if (cfg.get("transport") == "local" or args.no_systemd) else ""
    p = r.run(f"bash {r.path('free-ai-stack/cpu-box/setup-ubuntu-arm.sh')} {flags}", check=False)
    out = (p.stdout or b"").decode(errors="replace")
    say(out.rstrip())
    if p.returncode != 0:
        say((p.stderr or b"").decode(errors="replace")[-800:])
        die("Setup on the server did not finish. Fix the problem above and run 'install' again; it continues where it stopped.")
    cfg["installed_at"] = time.strftime("%Y-%m-%dT%H:%M:%S%z")
    cfg["arch"] = arch
    save_json(d / "settings.json", cfg)
    sync_placement(home, r)
    say("Install finished. Next: 'agents' to see which agents can move, then 'move'.")


def cmd_simple(args, home, what):
    r = remote_for(home)
    p = r.ctl(what)
    say((p.stdout or b"").decode(errors="replace").rstrip())
    if p.returncode != 0:
        sys.exit(p.returncode)


# ---------------------------------------------------------------- agents
def agents_file(home):
    return home / "agents" / "agents.json"


def read_agents(home):
    return load_json(agents_file(home), [])


def write_agents(home, rows):
    path = agents_file(home)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(rows), encoding="utf-8")
    tmp.replace(path)


def placement(home):
    return load_json(state_dir(home) / "placement.json", {"agents": {}})


def stay_list(home):
    return set(load_json(state_dir(home) / "stay-on-pc.json", {"agents": []}).get("agents", []))


def refusal(agent, stay):
    """Why an agent must stay on this PC, or None. Mirrored in the OSminiAI program."""
    model = str(agent.get("model", "")).strip().lower()
    base = str(agent.get("base_url", "")).strip().lower()
    name = str(agent.get("name", ""))
    if model == "local-private":
        return "uses the private model on this PC"
    if ":11434" in base or "ollama" in base:
        return "talks to the private model program (Ollama) on this PC"
    if agent.get("id") in stay or name in stay:
        return "marked to stay on this PC (private or 18+ work)"
    if agent.get("private") is True or agent.get("local_only") is True or agent.get("adult") is True:
        return "marked private or local-only"
    host = base.split("//", 1)[-1].split("/", 1)[0]
    host = host.rsplit(":", 1)[0] if not host.startswith("[") else host.split("]")[0] + "]"
    if host in ("127.0.0.1", "localhost", "[::1]") and ":4000" not in base:
        return "uses an AI address that only exists on this PC"
    return None


def find_agent(rows, wanted):
    for rec in rows:
        a = rec.get("agent", rec)
        if a.get("id") == wanted or a.get("name") == wanted:
            return rec
    return None


def cmd_agents(args, home):
    rows = read_agents(home)
    if not rows:
        say(f"No agents found in {agents_file(home)}. Start OSminiAI once, or pass --home.")
        return
    placed = placement(home).get("agents", {})
    stay = stay_list(home)
    for rec in rows:
        a = rec["agent"]
        why = refusal(a, stay)
        where = "on the cloud server" if placed.get(a["id"], {}).get("state") == "on-server" else "on this PC"
        ok = "can move (not selected by default)" if not why else f"can move if you choose it (not selected by default): {why}"
        say(f"- {a['name']}  [{where}]  permissions: {a.get('tool_mode', 'read-only')}  -> {ok}")


def cmd_keep_here(args, home):
    rows = read_agents(home)
    rec = find_agent(rows, args.agent)
    if not rec:
        die(f"No agent named {args.agent!r}.")
    data = load_json(state_dir(home) / "stay-on-pc.json", {"agents": []})
    if rec["agent"]["id"] not in data["agents"]:
        data["agents"].append(rec["agent"]["id"])
    save_json(state_dir(home) / "stay-on-pc.json", data)
    say(f"{rec['agent']['name']} will always stay on this PC.")


def sync_placement(home, r):
    """Tell the server which agents are allowed to run there, and drop agents it made itself."""
    placed = placement(home)
    allowed = {k for k, v in placed.get("agents", {}).items() if v.get("state") in ("on-server", "returning")}
    r.put_json({"agents": {k: v for k, v in placed.get("agents", {}).items()}}, "home/cloud-server/placement.json")
    # A fresh OSminiAI home creates starter agents, including "Local Private". They were never approved, so remove them.
    rows = r.get_json("home/agents/agents.json", None)
    if isinstance(rows, list):
        kept = [x for x in rows if x.get("agent", {}).get("id") in allowed]
        if len(kept) != len(rows):
            r.put_json(kept, "home/agents/agents.json")
            say(f"Removed {len(rows) - len(kept)} starter agent(s) the server created on its own (including the private one).")


def cmd_move(args, home):
    r = remote_for(home)
    rows = read_agents(home)
    rec = find_agent(rows, args.agent)
    if not rec:
        die(f"No agent named {args.agent!r}. Run 'agents' to see the list.")
    a = rec["agent"]
    why = refusal(a, stay_list(home))
    if why:
        say(f"WARNING: {a['name']} {why}. If you move it, this agent and its data will leave this PC, and the cloud provider's rules apply.")
        if "private model" in why:
            say("Note: the private model itself runs on this PC, so on the server this agent needs a cloud AI lane instead.")
    placed = placement(home)
    if placed.get("agents", {}).get(a["id"], {}).get("state") == "on-server":
        say(f"{a['name']} is already on the cloud server.")
        return
    if rec.get("pending_approval"):
        die(f"{a['name']} is waiting for your approval on this PC. Finish that first.")
    if not args.yes:
        say(f"Moving {a['name']} copies its settings to the cloud server (permissions stay '{a.get('tool_mode', 'read-only')}').")
        say("It stops answering on this PC until you bring it back, so it never runs in both places.")
        say("Chat history and workspace files are not copied. Run again with --yes after the owner agrees.")
        sys.exit(2)
    remote_rows = r.get_json("home/agents/agents.json", []) or []
    copy = {"agent": dict(a), "messages": [], "pending_approval": None}
    remote_rows = [x for x in remote_rows if x.get("agent", {}).get("id") != a["id"]] + [copy]
    r.put_json(remote_rows, "home/agents/agents.json")
    placed.setdefault("agents", {})[a["id"]] = {"state": "on-server", "name": a["name"], "since": time.strftime("%Y-%m-%dT%H:%M:%S%z")}
    save_json(state_dir(home) / "placement.json", placed)
    sync_placement(home, r)
    r.ctl("restart")
    say(f"{a['name']} now runs on the cloud server. On this PC it is paused until you bring it back.")


def fetch_results(home, r):
    listing = r.run(f"ls {r.path('home/cloud-jobs/done')} 2>/dev/null || true", check=False).stdout.decode().split()
    got = []
    for name in listing:
        if not name.endswith(".json"):
            continue
        local = state_dir(home) / "results" / name
        if r.download(f"home/cloud-jobs/done/{name}", local):
            got.append(local)
    return got


def cmd_bring_back(args, home):
    r = remote_for(home)
    rows = read_agents(home)
    rec = find_agent(rows, args.agent)
    if not rec:
        die(f"No agent named {args.agent!r}.")
    a = rec["agent"]
    placed = placement(home)
    if placed.get("agents", {}).get(a["id"], {}).get("state") != "on-server":
        say(f"{a['name']} is already on this PC.")
        return
    if not args.yes:
        die("Bringing an agent back stops it on the cloud server. Add --yes after the owner agrees.", 2)
    placed["agents"][a["id"]]["state"] = "returning"
    save_json(state_dir(home) / "placement.json", placed)
    sync_placement(home, r)
    time.sleep(1)
    remote_rows = r.get_json("home/agents/agents.json", []) or []
    remote = next((x for x in remote_rows if x.get("agent", {}).get("id") == a["id"]), None)
    if remote:
        for local in rows:
            if local["agent"]["id"] == a["id"]:
                local["messages"] = (local.get("messages") or []) + (remote.get("messages") or [])
        write_agents(home, rows)
        remote_rows = [x for x in remote_rows if x.get("agent", {}).get("id") != a["id"]]
        r.put_json(remote_rows, "home/agents/agents.json")
    fetch_results(home, r)
    placed["agents"].pop(a["id"], None)
    save_json(state_dir(home) / "placement.json", placed)
    sync_placement(home, r)
    say(f"{a['name']} is back on this PC, with the chat it had on the server.")


def cmd_queue(args, home):
    r = remote_for(home)
    rec = find_agent(read_agents(home), args.agent)
    if not rec:
        die(f"No agent named {args.agent!r}.")
    a = rec["agent"]
    if placement(home).get("agents", {}).get(a["id"], {}).get("state") != "on-server":
        die(f"{a['name']} is not on the cloud server. Move it first.")
    jid = time.strftime("%Y%m%d-%H%M%S") + "-" + uuid.uuid4().hex[:6]
    r.put_json({"id": jid, "agent_id": a["id"], "agent": a["name"], "message": args.message, "state": "queued",
                "queued_at": time.strftime("%Y-%m-%dT%H:%M:%S%z")}, f"home/cloud-jobs/queued/{jid}.json")
    say(f"Job {jid} queued for {a['name']} on the cloud server. It runs there even if this PC is off.")


def cmd_jobs(args, home):
    r = remote_for(home)
    fetch_results(home, r)
    folder = state_dir(home) / "results"
    files = sorted(folder.glob("*.json")) if folder.exists() else []
    if not files:
        say("No finished jobs yet.")
    for f in files:
        j = load_json(f, {})
        if args.agent and j.get("agent") != args.agent:
            continue
        say(f"- {j.get('id')}  {j.get('agent')}  {j.get('state')}  {j.get('finished_at', '')}")
        if j.get("reply"):
            say("    " + str(j["reply"]).replace("\n", "\n    ")[:1500])
        if j.get("error"):
            say("    error: " + str(j["error"]))
    waiting = r.run(f"ls {r.path('home/cloud-jobs/queued')} 2>/dev/null || true", check=False).stdout.decode().split()
    if waiting:
        say(f"{len(waiting)} job(s) still waiting or running on the server.")


def cmd_open(args, home):
    r = remote_for(home)
    if r.local:
        die("The test transport has no tunnel. Open the server's own address instead.")
    cmd = r.ssh_base() + ["-N", "-L", f"127.0.0.1:{LOCAL_AGENT_PORT}:127.0.0.1:{REMOTE_AGENT_PORT}",
                          "-L", f"127.0.0.1:{LOCAL_ROUTER_PORT}:127.0.0.1:4000", r.target()]
    say(f"Private tunnel open. Cloud agents dashboard: http://127.0.0.1:{LOCAL_AGENT_PORT}")
    say(f"Cloud switchboard for non-private work: http://127.0.0.1:{LOCAL_ROUTER_PORT}/v1")
    say("Press Ctrl+C to close the tunnel.")
    try:
        subprocess.run(cmd)
    except KeyboardInterrupt:
        pass


def cmd_remove(args, home):
    r = remote_for(home)
    placed = placement(home)
    on_server = [k for k, v in placed.get("agents", {}).items() if v.get("state") in ("on-server", "returning")]
    if not args.yes:
        say(f"This removes OSminiAI from the cloud server. {len(on_server)} agent(s) there come back to this PC first.")
        say("It does not delete the Oracle server itself. Add --yes after the owner agrees.")
        sys.exit(2)
    for aid in on_server:
        name = placed["agents"][aid].get("name", aid)
        cmd_bring_back(argparse.Namespace(agent=aid, yes=True), home)
        say(f"Brought back {name}.")
    p = r.ctl("remove --yes")
    say((p.stdout or b"").decode(errors="replace").rstrip())
    cfg = settings(home)
    cfg["removed_at"] = time.strftime("%Y-%m-%dT%H:%M:%S%z")
    save_json(state_dir(home) / "settings.json", cfg)
    say("The cloud server no longer runs OSminiAI. To stop Oracle from keeping the machine, delete the instance in Oracle Cloud.")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--home", help="OSminiAI data folder on this PC (default: $OSMINIAI_HOME or ~/.osminiai)")
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("prepare")
    p = sub.add_parser("install")
    p.add_argument("--address")
    p.add_argument("--user")
    p.add_argument("--binary", help="OSminiAI program (or release .tar.gz) for the server's processor type")
    p.add_argument("--archive", help="Full OSminiAI release .tar.gz archive for the server's processor type")
    p.add_argument("--no-download", action="store_true", help="do not download the official OSminiAI release when no program is found locally")
    p.add_argument("--local-root", help=argparse.SUPPRESS)
    p.add_argument("--no-systemd", action="store_true")
    p.add_argument("--copy-keys", action="store_true", help="copy cloud AI keys from this PC, only after the owner says yes")
    p.add_argument("--key", help="private SSH key for the server (default: the one made by prepare)")
    p.add_argument("--yes", action="store_true")
    for n in ("status", "test", "stop", "start", "restart", "logs", "open", "agents"):
        sub.add_parser(n)
    for n in ("move", "bring-back", "keep-here"):
        p = sub.add_parser(n)
        p.add_argument("--agent", required=True)
        if n != "keep-here":
            p.add_argument("--yes", action="store_true")
    p = sub.add_parser("queue")
    p.add_argument("--agent", required=True)
    p.add_argument("--message", required=True)
    p = sub.add_parser("jobs")
    p.add_argument("--agent")
    p = sub.add_parser("remove")
    p.add_argument("--yes", action="store_true")
    args = ap.parse_args()
    home = pc_home(args)
    if args.cmd == "prepare":
        cmd_prepare(args, home)
    elif args.cmd == "install":
        cmd_install(args, home)
    elif args.cmd in ("status", "test", "stop", "start", "restart", "logs"):
        cmd_simple(args, home, args.cmd)
    elif args.cmd == "agents":
        cmd_agents(args, home)
    elif args.cmd == "keep-here":
        cmd_keep_here(args, home)
    elif args.cmd == "move":
        cmd_move(args, home)
    elif args.cmd == "bring-back":
        cmd_bring_back(args, home)
    elif args.cmd == "queue":
        cmd_queue(args, home)
    elif args.cmd == "jobs":
        cmd_jobs(args, home)
    elif args.cmd == "open":
        cmd_open(args, home)
    elif args.cmd == "remove":
        cmd_remove(args, home)


if __name__ == "__main__":
    main()
