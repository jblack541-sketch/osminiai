#!/usr/bin/env python3
"""Verify Linux x86_64 update chains and post-update stale-file repair.

Usage:
  python3 scripts/test-update-repair.py <path-to-1.9.18-linux-x86_64.tar.gz> <work-dir>

Tests:
  Chain 1: v1.9.16 -> v1.9.17 -> v1.9.18 (with a user edit to free-ai-stack/README.md)
  Chain 2: v1.9.16 -> v1.9.18            (with a user edit to README.md; 1.9.16 updater runs,
                                          then 1.9.18 repairs all 9 stale unmodified files)
"""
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

RELEASE_BASE = "https://github.com/jblack541-sketch/osminiai/releases/download"
LATEST_PATH = "/repos/jblack541-sketch/osminiai/releases/latest"
SUMS_NAME = "SHA256SUMS.txt"

SHIPPED_FILES = (
    "free-ai-stack/AGENT-SETUP.md",
    "free-ai-stack/AI-INSTALL-PROMPT.md",
    "free-ai-stack/README.md",
    "free-ai-stack/osminiai-skill/free-stack/SKILL.md",
    "free-ai-stack/cpu-box/setup-ubuntu-arm.sh",
    "free-ai-stack/cpu-box/cloud-server.py",
    "free-ai-stack/osminiai-skill/setup-free-stack.json",
    "free-ai-stack/skills/setup-free-stack.json",
    "skills/setup-free-stack.json",
)
EXECUTABLE_FILES = {
    "free-ai-stack/cpu-box/setup-ubuntu-arm.sh",
    "free-ai-stack/cpu-box/cloud-server.py",
}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def parse_sums(sums_path: Path) -> dict[str, str]:
    sums: dict[str, str] = {}
    for line in sums_path.read_text(encoding="utf-8", errors="replace").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(maxsplit=1)
        if len(parts) == 2:
            digest, name = parts
            sums[Path(name.lstrip("*")).name] = digest.lower()
    return sums


def download_file(url: str, dest: Path) -> None:
    req = urllib.request.Request(url, headers={"User-Agent": "OSminiAI-UpdateRepairQA/1.9.18"})
    with urllib.request.urlopen(req, timeout=180) as src, dest.open("wb") as dst:
        shutil.copyfileobj(src, dst)


def fetch_published_release(tag: str, work: Path, report_downloads: dict) -> Path:
    asset = f"osminiai-{tag}-linux-x86_64.tar.gz"
    archive = work / asset
    sums_file = work / f"SHA256SUMS-{tag}.txt"
    base = f"{RELEASE_BASE}/{tag}"

    download_file(f"{base}/{SUMS_NAME}", sums_file)
    sums = parse_sums(sums_file)
    if asset not in sums:
        raise ValueError(f"{SUMS_NAME} for {tag} does not list {asset}")
    expected = sums[asset]

    if not archive.is_file() or sha256_file(archive) != expected:
        download_file(f"{base}/{asset}", archive)

    actual = sha256_file(archive)
    if actual != expected:
        raise ValueError(f"SHA-256 mismatch for {asset}: got {actual}, expected {expected}")

    report_downloads[tag] = {"asset": asset, "sha256": actual, "verified": True}
    return archive


def extract_tarball(archive: Path, dest: Path) -> None:
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True)
    with tarfile.open(archive, "r:gz") as tar:
        if sys.version_info >= (3, 12):
            tar.extractall(dest, filter="data")
        else:
            tar.extractall(dest)
    entries = list(dest.iterdir())
    if len(entries) == 1 and entries[0].is_dir():
        root = entries[0]
        for child in root.iterdir():
            child.rename(dest / child.name)
        root.rmdir()


def clean_env(**extra: str) -> dict[str, str]:
    env = os.environ.copy()
    env.pop("OSMINIAI_NO_UPDATE", None)
    env.pop("OSMINIAI_NO_REPAIR", None)
    env.update(extra)
    return env


def run_cmd(binary: Path, *args: str | Path, env: dict[str, str] | None = None) -> tuple[str, str]:
    cmd = [str(binary), *(str(a) for a in args)]
    result = subprocess.run(
        cmd,
        env=env if env is not None else clean_env(),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=300,
    )
    if result.returncode != 0:
        raise RuntimeError(
            f"command {cmd} exited {result.returncode}\nSTDOUT:\n{result.stdout}\nSTDERR:\n{result.stderr}"
        )
    return result.stdout.strip(), result.stderr.strip()


def run_local_update(install: Path, home: Path, archive: Path, tag: str) -> dict:
    asset_name = f"osminiai-{tag}-linux-x86_64.tar.gz"
    digest = sha256_file(archive)
    sums_bytes = f"{digest}  {asset_name}\n".encode("utf-8")
    base_url_holder = [""]

    class FeedHandler(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            if self.path == LATEST_PATH:
                body: bytes | None = json.dumps({
                    "tag_name": tag,
                    "assets": [
                        {"name": a, "browser_download_url": f"{base_url_holder[0]}/{a}"}
                        for a in (asset_name, SUMS_NAME)
                    ],
                }).encode("utf-8")
            elif self.path == "/" + SUMS_NAME:
                body = sums_bytes
            elif self.path == "/" + asset_name:
                body = None
            else:
                self.send_error(404)
                return

            self.send_response(200)
            size = archive.stat().st_size if body is None else len(body)
            self.send_header("Content-Length", str(size))
            self.end_headers()
            if body is None:
                with archive.open("rb") as src:
                    shutil.copyfileobj(src, self.wfile)
            else:
                self.wfile.write(body)

        def log_message(self, fmt: str, *args: object) -> None:
            pass

    binary = install / "osminiai"
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), FeedHandler) as server:
        base_url = f"http://127.0.0.1:{server.server_port}"
        base_url_holder[0] = base_url
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            env = clean_env(
                OSMINIAI_UPDATE_API=base_url,
                OSMINIAI_UPDATE_TARGET=str(binary),
            )
            stdout, stderr = run_cmd(binary, "--home", home, "update", env=env)
        finally:
            server.shutdown()

    return {
        "target_tag": tag,
        "archive_sha256": digest,
        "stdout": stdout,
        "stderr": stderr,
    }


def check_file_matches(install: Path, payload: Path, rel: str) -> dict:
    dest = install / rel
    expected = payload / rel
    exists = dest.is_file()
    actual_bytes = dest.read_bytes() if exists else b""
    expected_bytes = expected.read_bytes()
    exact_match = exists and (actual_bytes == expected_bytes)
    exec_ok = (not (rel in EXECUTABLE_FILES)) or (exists and os.access(dest, os.X_OK))
    return {
        "exists": exists,
        "exact_match": exact_match,
        "executable_ok": exec_ok,
        "actual_sha256": hashlib.sha256(actual_bytes).hexdigest() if exists else None,
        "expected_sha256": hashlib.sha256(expected_bytes).hexdigest(),
    }


def run_chain_1(
    archive_16: Path,
    archive_17: Path,
    archive_18: Path,
    payload_18: Path,
    work: Path,
    part: dict,
) -> None:
    """Chain 1: 1.9.16 -> 1.9.17 -> 1.9.18 with a user edit to free-ai-stack/README.md."""
    install = work / "chain1-install"
    home = work / "chain1-home"
    if home.exists():
        shutil.rmtree(home)
    home.mkdir(parents=True)

    extract_tarball(archive_16, install)
    binary = install / "osminiai"

    v0, _ = run_cmd(binary, "--version")
    part["version_initial"] = v0
    assert v0 == "osminiai 1.9.16", f"expected 1.9.16, got {v0!r}"

    edited_rel = "free-ai-stack/README.md"
    edited_path = install / edited_rel
    with edited_path.open("ab") as f:
        f.write(b"\n<!-- USER EDIT CHAIN 1: DO NOT OVERWRITE -->\n")
    edited_bytes = edited_path.read_bytes()
    part["user_edited_file"] = edited_rel

    part["step_16_to_17"] = run_local_update(install, home, archive_17, "v1.9.17")
    v1, _ = run_cmd(binary, "--version")
    part["version_after_17"] = v1
    assert v1 == "osminiai 1.9.17", f"expected 1.9.17, got {v1!r}"

    part["step_17_to_18"] = run_local_update(install, home, archive_18, "v1.9.18")
    v2, _ = run_cmd(binary, "--version")
    part["version_after_18"] = v2
    assert v2 == "osminiai 1.9.18", f"expected 1.9.18, got {v2!r}"

    # Start 1.9.18 so any post-update repair runs.
    doc_out, doc_err = run_cmd(binary, "--home", home, "doctor", "--json")
    doctor = json.loads(doc_out)
    part["doctor_version"] = doctor.get("version")
    part["doctor_stderr"] = doc_err
    assert doctor.get("version") == "1.9.18", doctor

    file_results = {}
    failures = []
    for rel in SHIPPED_FILES:
        if rel == edited_rel:
            continue
        res = check_file_matches(install, payload_18, rel)
        file_results[rel] = res
        if not res["exact_match"] or not res["executable_ok"]:
            failures.append(f"{rel}: {res}")

    preserved = edited_path.is_file() and edited_path.read_bytes() == edited_bytes
    part["unmodified_files"] = file_results
    part["user_edit_preserved"] = preserved

    if failures:
        raise AssertionError("Chain 1 unmodified file mismatches: " + "; ".join(failures))
    if not preserved:
        raise AssertionError(f"Chain 1 user edit to {edited_rel} was overwritten")


def run_chain_2(
    archive_16: Path,
    archive_18: Path,
    payload_18: Path,
    work: Path,
    part: dict,
) -> None:
    """Chain 2: 1.9.16 -> 1.9.18 (1.9.16 updater runs, then 1.9.18 repairs all 9 files)."""
    install = work / "chain2-install"
    home = work / "chain2-home"
    if home.exists():
        shutil.rmtree(home)
    home.mkdir(parents=True)

    extract_tarball(archive_16, install)
    binary = install / "osminiai"

    v0, _ = run_cmd(binary, "--version")
    part["version_initial"] = v0
    assert v0 == "osminiai 1.9.16", f"expected 1.9.16, got {v0!r}"

    edited_rel = "README.md"
    edited_path = install / edited_rel
    with edited_path.open("ab") as f:
        f.write(b"\n<!-- USER EDIT CHAIN 2: DO NOT OVERWRITE -->\n")
    edited_bytes = edited_path.read_bytes()
    part["user_edited_file"] = edited_rel

    # Run 1.9.16's updater directly to 1.9.18.
    part["step_16_to_18"] = run_local_update(install, home, archive_18, "v1.9.18")
    v1, _ = run_cmd(binary, "--version")
    part["version_after_18"] = v1
    assert v1 == "osminiai 1.9.18", f"expected 1.9.18, got {v1!r}"

    # Record which of the 9 files were still stale right after 1.9.16's updater finished.
    stale_before = [
        rel for rel in SHIPPED_FILES
        if (install / rel).is_file() and (install / rel).read_bytes() != (payload_18 / rel).read_bytes()
    ]
    part["stale_before_first_18_run"] = stale_before

    # Run 1.9.18 once (doctor triggers startup repair).
    doc_out, doc_err = run_cmd(binary, "--home", home, "doctor", "--json")
    doctor = json.loads(doc_out)
    part["doctor_version"] = doctor.get("version")
    part["first_run_stderr"] = doc_err
    assert doctor.get("version") == "1.9.18", doctor

    file_results = {}
    failures = []
    for rel in SHIPPED_FILES:
        res = check_file_matches(install, payload_18, rel)
        file_results[rel] = res
        if not res["exact_match"] or not res["executable_ok"]:
            failures.append(f"{rel}: {res}")

    preserved = edited_path.is_file() and edited_path.read_bytes() == edited_bytes
    part["repaired_files"] = file_results
    part["user_edit_preserved"] = preserved

    # Second run should be idempotent (no further refresh message).
    _, second_err = run_cmd(binary, "--home", home, "doctor", "--json")
    part["second_run_stderr"] = second_err
    part["second_run_idempotent"] = "refreshed" not in second_err.lower()

    if failures:
        raise AssertionError("Chain 2 stale file repair mismatches: " + "; ".join(failures))
    if not preserved:
        raise AssertionError(f"Chain 2 user edit to {edited_rel} was overwritten")
    if not part["second_run_idempotent"]:
        raise AssertionError(f"Chain 2 second run was not idempotent: {second_err!r}")


def main() -> int:
    if len(sys.argv) != 3:
        print(
            f"Usage: {sys.argv[0]} <path-to-1.9.18-linux-x86_64.tar.gz> <work-dir>",
            file=sys.stderr,
        )
        return 2

    archive_18 = Path(sys.argv[1]).resolve()
    work = Path(sys.argv[2]).resolve()
    if not archive_18.is_file():
        print(f"FAIL: candidate archive not found: {archive_18}", file=sys.stderr)
        return 2

    work.mkdir(parents=True, exist_ok=True)
    report: dict = {
        "candidate_archive": str(archive_18),
        "candidate_sha256": sha256_file(archive_18),
        "downloads": {},
        "chain_1_16_to_17_to_18": {"pass": False},
        "chain_2_16_to_18": {"pass": False},
    }

    try:
        archive_16 = fetch_published_release("v1.9.16", work, report["downloads"])
        archive_17 = fetch_published_release("v1.9.17", work, report["downloads"])
        payload_18 = work / "payload-1.9.18"
        extract_tarball(archive_18, payload_18)

        for key, label, fn, args in (
            (
                "chain_1_16_to_17_to_18",
                "Chain 1 (1.9.16 -> 1.9.17 -> 1.9.18)",
                run_chain_1,
                (archive_16, archive_17, archive_18, payload_18, work),
            ),
            (
                "chain_2_16_to_18",
                "Chain 2 (1.9.16 -> 1.9.18)",
                run_chain_2,
                (archive_16, archive_18, payload_18, work),
            ),
        ):
            try:
                fn(*args, report[key])
                report[key]["pass"] = True
                print(f"[PASS] {label}")
            except Exception as exc:
                report[key]["error"] = repr(exc)
                print(f"[FAIL] {label}: {exc}", file=sys.stderr)
    except Exception as exc:
        report["setup_error"] = repr(exc)
        print(f"[FAIL] Setup error: {exc}", file=sys.stderr)
    finally:
        report["pass"] = (
            report["chain_1_16_to_17_to_18"]["pass"]
            and report["chain_2_16_to_18"]["pass"]
        )
        report_path = work / "update-repair-report.json"
        report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"Report written to {report_path}")

    if report["pass"]:
        print("=== UPDATE REPAIR QA PASSED ===")
        return 0
    print("=== UPDATE REPAIR QA FAILED ===", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
