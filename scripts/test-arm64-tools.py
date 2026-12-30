#!/usr/bin/env python3
"""Install and execute the portable tools on a native Linux ARM64 runner."""
import json
import subprocess
import sys
import time
from pathlib import Path

TOOLS = ("ffmpeg", "uv", "node", "jq", "ripgrep", "yt-dlp", "imagemagick")


def run(cmd, *, refusal=False):
    result = subprocess.run(cmd, capture_output=True, text=True, timeout=600)
    output = (result.stdout + "\n" + result.stderr).strip()
    if refusal:
        if result.returncode <= 0 or "Linux ARM64" not in output:
            raise RuntimeError(f"expected Linux ARM64 refusal ({result.returncode}): {output}")
    elif result.returncode or not output:
        raise RuntimeError(f"{cmd} exited {result.returncode}: {output}")
    return output if refusal else result.stdout.strip() or result.stderr.strip()


def main():
    binary, out, home = (Path(arg).resolve() for arg in sys.argv[1:])
    out.mkdir(parents=True, exist_ok=True)
    home.mkdir(parents=True, exist_ok=True)
    if any(home.iterdir()):
        raise SystemExit(f"Expected an empty tools home: {home}")
    cli = [binary, "--home", home, "tools"]
    checks = {}
    for name in (*TOOLS, "blender"):
        start = time.monotonic()
        check = checks[name] = {"pass": False}
        try:
            install = [*cli, "install", name]
            if name == "blender":
                check["refusal"] = run(install, refusal=True)
            else:
                run(install)
                # `tools list` emits JSON unconditionally in 1.9.17.
                installed = json.loads(run([*cli, "list"]))
                exe = {t["name"]: t["binary"] for t in installed}[name]
                check["binary"] = exe
                flag = "-version" if name == "ffmpeg" else "--version"
                check["version"] = run([exe, flag]).splitlines()[0]
            check["pass"] = True
        except (OSError, ValueError, KeyError, RuntimeError, subprocess.TimeoutExpired) as exc:
            check["error"] = str(exc)
        check["elapsed_s"] = round(time.monotonic() - start, 3)
        detail = check.get("error") or check.get("version") or check["refusal"]
        print(f"[{'PASS' if check['pass'] else 'FAIL'}] {name} ({check['elapsed_s']}s): {detail[:200]}")
    passed = all(c["pass"] for c in checks.values())
    report = {"pass": passed, "checks": checks}
    (out / "tools-report.json").write_text(json.dumps(report, indent=2) + "\n")
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
