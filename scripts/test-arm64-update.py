#!/usr/bin/env python3
"""Exercise the published and candidate ARM64 updaters against local releases."""
import hashlib
import http.server
import json
import os
import shutil
import subprocess
import sys
import tarfile
import threading
import urllib.request
from pathlib import Path

RELEASE = "https://github.com/jblack541-sketch/osminiai/releases/download/v1.9.16/"
LATEST = "/repos/jblack541-sketch/osminiai/releases/latest"
SUMS = "SHA256SUMS.txt"
BROWSER = "osminibrowser/headless_shell"
ICD = "vrooom/vrooom_icd.json"
MARKER = "vrooom/UPDATED_1918.txt"
GUIDES = (
    "free-ai-stack/AGENT-SETUP.md",
    "free-ai-stack/AI-INSTALL-PROMPT.md",
    "free-ai-stack/README.md",
    "free-ai-stack/osminiai-skill/free-stack/SKILL.md",
    "free-ai-stack/cpu-box/setup-ubuntu-arm.sh",
    "README.md",
)


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def published_archive(work, report):
    archive = work / "osminiai-v1.9.16-linux-arm64.tar.gz"
    for path in (work / SUMS, archive):
        with urllib.request.urlopen(RELEASE + path.name, timeout=180) as src, path.open("wb") as dst:
            shutil.copyfileobj(src, dst)
    sums = {}
    for line in (work / SUMS).read_text().splitlines():
        if line.strip():
            digest, name = line.split(maxsplit=1)
            sums[Path(name.lstrip("*")).name] = digest.lower()
    report["published_sha256"] = sha256(archive)
    if report["published_sha256"] != sums[archive.name]:
        raise ValueError(f"SHA-256 mismatch for {archive.name}")
    return archive


def extract(archive, dest):
    dest.mkdir()
    with tarfile.open(archive, "r:gz") as tar:
        tar.extractall(dest, filter="data")
    root, = dest.iterdir()
    for path in root.iterdir():
        path.rename(dest / path.name)
    root.rmdir()


def run(binary, *args, env=None):
    result = subprocess.run([binary, *args], env=env, capture_output=True, text=True, timeout=300)
    if result.returncode:
        raise RuntimeError(f"{args} exited {result.returncode}: {result.stdout}\n{result.stderr}")
    return result.stdout.strip()


def update(install, home, archive, tag, part):
    name = f"osminiai-{tag}-linux-arm64.tar.gz"
    part.update(tag=tag, sha256=sha256(archive))
    sums = f"{part['sha256']}  {name}\n".encode()

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path == LATEST:
                body = json.dumps({
                    "tag_name": tag,
                    "assets": [{"name": asset, "browser_download_url": f"{base}/{asset}"}
                               for asset in (name, SUMS)],
                }).encode()
            elif self.path == "/" + SUMS:
                body = sums
            elif self.path == "/" + name:
                body = None
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Length", str(archive.stat().st_size if body is None else len(body)))
            self.end_headers()
            if body is None:
                with archive.open("rb") as src:
                    shutil.copyfileobj(src, self.wfile)
            else:
                self.wfile.write(body)

    binary = install / "osminiai"
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        base = f"http://127.0.0.1:{server.server_port}"
        env = dict(os.environ, OSMINIAI_UPDATE_API=base, OSMINIAI_UPDATE_TARGET=str(binary))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            part["update_output"] = run(binary, "--home", home, "update", env=env)
        finally:
            server.shutdown()


def guides(root):
    return {name: sha256(root / name) for name in GUIDES}


def published_check(old, candidate, payload, work, candidate_version, part):
    install = work / "install-16"
    home = work / "home-16"
    extract(old, install)
    binary = install / "osminiai"
    part["before"] = run(binary, "--version")
    assert part["before"] == "osminiai 1.9.16", part["before"]
    for folder in ("osminibrowser", "vrooom"):
        assert not (install / folder).exists(), f"unexpected {folder} in v1.9.16"
    before = guides(install)
    update(install, home, candidate, "v1.9.17", part)
    part["after"] = run(binary, "--version")
    assert part["after"] == f"osminiai {candidate_version}", part["after"]
    actual, expected = guides(install), guides(payload)
    status = part["guides"] = {}
    for name in GUIDES:
        if actual[name] == expected[name]:
            status[name] = "identical in both releases" if before[name] == actual[name] else "refreshed"
        elif actual[name] == before[name]:
            status[name] = "retained v1.9.16"
        else:
            raise AssertionError(f"Unexpected guide content: {name}")
    for path in (BROWSER, "vrooom/libvulkan_vrooom.so"):
        assert (install / path).is_file(), path
    gfx = json.loads(run(binary, "--home", home, "doctor", "--json"))["graphics"]
    part["graphics"] = gfx
    assert gfx["cpu_renderers"]["vrooom"]["usable"] is True, gfx
    assert gfx["bundled_browser"] == str(install / BROWSER), gfx


def candidate_check(old, payload, work, candidate_version, part):
    install = work / "install-17-check"
    extract(old, install)
    shutil.copy2(payload / "osminiai", install / "osminiai")
    part["before"] = run(install / "osminiai", "--version")
    assert part["before"] == f"osminiai {candidate_version}", part["before"]
    shutil.copytree(payload / "vrooom", install / "vrooom")
    with (install / ICD).open("a") as manifest:
        manifest.write("\n// pre-update sentinel\n")

    # Mark even guides identical across releases so a skipped replacement fails.
    for name in GUIDES:
        with (payload / name).open("a") as guide:
            guide.write("\n# QA v1.9.18\n" if name.endswith(".sh") else "\n<!-- QA v1.9.18 -->\n")
    (payload / MARKER).write_text("v1.9.18\n")
    (payload / ICD).write_text(json.dumps(json.loads((payload / ICD).read_text()), indent=2) + "\n")
    # The installed binary is already the candidate, so the local feed must
    # advertise a newer version or the updater correctly skips the install.
    offered = "1.9.19" if candidate_version != "1.9.19" else "1.9.20"
    root = f"osminiai-v{offered}-linux-arm64"
    archive = work / (root + ".tar.gz")
    with tarfile.open(archive, "w:gz", compresslevel=1) as tar:
        tar.add(payload, arcname=root)
    part["offered_tag"] = "v" + offered
    update(install, work / "home-17", archive, "v" + offered, part)
    checks = part["matches_payload"] = {
        name: (install / name).is_file() and sha256(install / name) == sha256(payload / name)
        for name in (*GUIDES, BROWSER, ICD, MARKER)
    }
    assert all(checks.values()), checks


def main():
    candidate, out, work = (Path(arg).resolve() for arg in sys.argv[1:])
    out.mkdir(parents=True, exist_ok=True)
    report = {"part_a": {"pass": False}, "part_b": {"pass": False}}
    try:
        work.mkdir(parents=True, exist_ok=True)
        old = published_archive(work, report)
        payload = work / "payload-17"
        extract(candidate, payload)
        import re
        match = re.search(r"osminiai-v([0-9]+\.[0-9]+\.[0-9]+)-linux-arm64", candidate.name)
        candidate_version = match.group(1) if match else "1.9.18"
        for key, check, args in (
            ("part_a", published_check, (old, candidate, payload, work, candidate_version)),
            ("part_b", candidate_check, (old, payload, work, candidate_version)),
        ):
            try:
                check(*args, report[key])
                report[key]["pass"] = True
            except Exception as exc:
                report[key]["error"] = repr(exc)
                print(f"{key}: {exc!r}", file=sys.stderr)
    except Exception as exc:
        report["setup_error"] = repr(exc)
        raise
    finally:
        (out / "update-report.json").write_text(json.dumps(report, indent=2) + "\n")
    return 0 if report["part_a"]["pass"] and report["part_b"]["pass"] else 1


if __name__ == "__main__":
    sys.exit(main())
