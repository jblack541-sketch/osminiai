#!/usr/bin/env python3
"""Build android-gaps-report.json from the Rust test log and the Android JUnit XML.

Usage: android-gaps-report.py <out.json> [--cargo-log FILE] [--junit-dir DIR] [--apk FILE]
Exit status is 1 when any recorded suite has failures, or when a live-server test was
skipped (the live server must really have been exercised).
"""
import argparse
import glob
import json
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("out")
parser.add_argument("--cargo-log")
parser.add_argument("--junit-dir")
parser.add_argument("--apk")
args = parser.parse_args()

report = {"rust": None, "android": None, "apk": None, "exercised": [], "not_exercised": [], "problems": []}

if args.cargo_log and Path(args.cargo_log).is_file():
    text = Path(args.cargo_log).read_text(errors="replace")
    passed = failed = ignored = 0
    for m in re.finditer(r"test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored", text):
        passed += int(m.group(2))
        failed += int(m.group(3))
        ignored += int(m.group(4))
    cases = re.findall(r"^test (\S+) \.\.\. (ok|FAILED|ignored)", text, re.M)
    report["rust"] = {
        "passed": passed, "failed": failed, "ignored": ignored,
        "cases": [{"name": n, "result": r} for n, r in cases],
    }
    if failed or passed == 0:
        report["problems"].append(f"rust: {failed} failed, {passed} passed")

if args.junit_dir:
    suites = []
    for path in sorted(glob.glob(str(Path(args.junit_dir) / "TEST-*.xml"))):
        root = ET.parse(path).getroot()
        cases = []
        for case in root.iter("testcase"):
            state = "passed"
            if case.find("failure") is not None or case.find("error") is not None:
                state = "failed"
            elif case.find("skipped") is not None:
                state = "skipped"
            cases.append({"name": case.get("name"), "result": state})
        suites.append({
            "suite": root.get("name"),
            "tests": int(root.get("tests", 0)),
            "failures": int(root.get("failures", 0)),
            "errors": int(root.get("errors", 0)),
            "skipped": int(root.get("skipped", 0)),
            "cases": cases,
        })
    report["android"] = suites
    for s in suites:
        if s["failures"] or s["errors"]:
            report["problems"].append(f"android {s['suite']}: {s['failures']} failures, {s['errors']} errors")
        if s["suite"].endswith("LiveServerIntegrationTest") and s["skipped"]:
            report["problems"].append("LiveServerIntegrationTest was skipped: the real server was not used")
    if not any(s["suite"].endswith("LiveServerIntegrationTest") for s in suites):
        report["problems"].append("LiveServerIntegrationTest did not run")

if args.apk and Path(args.apk).is_file():
    report["apk"] = {"path": args.apk, "bytes": Path(args.apk).stat().st_size}
else:
    report["problems"].append("debug APK missing")

report["exercised"] = [
    "Rust: phone owner endpoints (files, approvals, agents) unit + router-level tests",
    "Rust: explicit host phone-control grant (default-off 403 until owner grants on host, revoked on token rotation)",
    "Rust: file path-traversal, escaping symlink, and executable/shebang upload refusals",
    "Rust: paid-approval spend guard (fail-closed NaN/zero-limit, cumulative spend, missing billing) and 403/428 refusals",
    "Android: debug APK compiles; JVM unit tests for parsing, confirmations and upload rules",
    "Android: the app's real TeamApi owner calls against a real local osminiai server binary "
    "(general file upload/list/download, approvals with explicit confirmation, agent start/stop "
    "confirmation, 403 for ungranted phone before host grant, bot token, agent header/UA and unpaired callers)",
]
report["not_exercised"] = [
    "Real physical phone hardware: UI screens, confirmation dialogs, and screenshots are exercised "
    "in the companion android-emulator CI job on a headless x86_64 emulator (emulator evidence only, not a physical phone)",
    "Android system DocumentsUI picker UI: the emulator test stubs ACTION_OPEN_DOCUMENT with a real FileProvider content URI",
    "Paid (Modal cloud GPU) approvals against a live server: no Modal CLI or billing in CI; "
    "covered by Rust unit tests only",
    "Real external coding agent CLIs (Codex/Claude/etc.): emulator test registers and runs a real custom agent process on the host",
]

Path(args.out).write_text(json.dumps(report, indent=2) + "\n")
print(json.dumps({k: report[k] for k in ("problems",)}, indent=2))
sys.exit(1 if report["problems"] else 0)
