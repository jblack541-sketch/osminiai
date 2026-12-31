#!/usr/bin/env python3
"""Run the real Android emulator E2E test against a real local osminiai server.

Starts osminiai on the CI runner (reachable from the emulator at 10.0.2.2), pairs a
phone, verifies default-off 403 on approvals/agents before granting `osminiai host
phone-control allow`, seeds a bot and DemoAgent, runs connectedDebugAndroidTest for
OwnerEmulatorE2eTest, captures screenshots via `adb exec-out screencap -p`, verifies
server-side state for every UI action, and writes emulator-e2e-report.json.
"""
import argparse
import base64
import hashlib
import http.server
import json
import os
import shutil
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
import xml.etree.ElementTree as ET
from pathlib import Path

LOCAL_PORT = 17440
HELPER_PORT = 17445
LOCAL_URL = f"http://127.0.0.1:{LOCAL_PORT}"
ALLOWED_SCREENSHOTS = {
    "emulator-pairing.png",
    "files-tab.png",
    "files-download.png",
    "approvals-tab.png",
    "agents-tab.png",
    "team-chat.png",
    "home-agents.png",
    "watch-tab.png",
    "builtin-chat-reply.png",
    "builtin-chat-photo.png",
    "builtin-chat-image-approval.png",
    "builtin-chat-deny.png",
    "builtin-chat-missing-image-approval.png",
}
REQUIRED_SCREENSHOTS = sorted(name for name in ALLOWED_SCREENSHOTS if name != "builtin-chat-missing-image-approval.png")
REQUIRED_TESTS = {
    "pairing": "test01_pairAndConnectToRealServer",
    "files": "test02_ownerFilesTabUploadsAndListsGeneralFile",
    "file_download_from_computer": "test07_downloadFileFromComputer",
    "approvals_explicit_confirmation": "test03_ownerApprovalsTabApprovesPendingRequest",
    "agents_explicit_confirmation": "test04_ownerAgentsTabStartsAndStopsAgentWithConfirmation",
    "team_chat_send_receive": "test05_teamChatSendsAndReceives",
    "notifications_new_message_diff": "test06_newTeamMessageDiffDetection",
    "mini_redesign_builtin_chat": "test08_redesignedUnifiedHomeBuiltinChatPhotoImageAndWatch",
}


def http_call(method, url, body=None, token=None, timeout=30):
    data = None if body is None else json.dumps(body).encode("utf-8")
    req = urllib.request.Request(url, data=data, method=method)
    if data is not None:
        req.add_header("Content-Type", "application/json")
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as res:
            raw = res.read()
            try:
                parsed = json.loads(raw or b"{}")
            except Exception:
                parsed = raw
            return res.status, parsed
    except urllib.error.HTTPError as e:
        raw = e.read() or b"{}"
        try:
            parsed = json.loads(raw)
        except Exception:
            parsed = {"raw": raw.decode("utf-8", "replace")}
        return e.code, parsed


def adb(*args, check=True, timeout=60):
    return subprocess.run(
        ["adb", *args],
        capture_output=True,
        check=check,
        timeout=timeout,
    )


def wait_for_emulator():
    adb("wait-for-device", timeout=120)
    for _ in range(120):
        out = adb("shell", "getprop", "sys.boot_completed", check=False).stdout.decode().strip()
        if out == "1":
            break
        time.sleep(1)
    else:
        raise SystemExit("Android emulator did not finish booting")
    adb("shell", "input", "keyevent", "82", check=False)
    adb("shell", "wm", "dismiss-keyguard", check=False)
    # A slow headless launcher can raise a system "isn't responding" dialog that takes
    # window focus away from the app and breaks Espresso keyboard dismissal.
    adb("shell", "settings", "put", "global", "hide_error_dialogs", "1", check=False)
    adb("shell", "am", "force-stop", "com.google.android.apps.nexuslauncher", check=False)


def emulator_info():
    props = {}
    for key, prop in [
        ("android_release", "ro.build.version.release"),
        ("api_level", "ro.build.version.sdk"),
        ("model", "ro.product.model"),
        ("abi", "ro.product.cpu.abi"),
        ("build_fingerprint", "ro.build.fingerprint"),
    ]:
        props[key] = adb("shell", "getprop", prop, check=False).stdout.decode("utf-8", "replace").strip()
    return props


class HelperState:
    def __init__(self, out_dir: Path, phone_local_url: str, phone_token: str, bot_token: str, home_dir: Path):
        self.out_dir = out_dir
        self.phone_local_url = phone_local_url
        self.phone_token = phone_token
        self.bot_token = bot_token
        self.home_dir = home_dir
        self.screenshots = {}
        self.verifications = {}
        self.seeded_download_file = None
        self.approval_thread = None
        self.approval_writer_status = None
        self.lock = threading.Lock()


def make_helper_handler(state: HelperState):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, fmt, *args):
            sys.stderr.write(f"[emulator-helper] {fmt % args}\n")

        def send_json(self, code, payload):
            raw = json.dumps(payload).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self):
            parsed = urllib.parse.urlparse(self.path)
            qs = urllib.parse.parse_qs(parsed.query)
            if parsed.path == "/verify-team-message":
                text = (qs.get("text") or [""])[0]
                if not text:
                    return self.send_json(400, {"ok": False, "error": "missing message text"})
                for _ in range(60):
                    code, body = http_call("GET", state.phone_local_url + "/api/team/chat", token=state.phone_token)
                    if code == 200 and isinstance(body, dict):
                        match = next((m for m in body.get("messages", [])
                                      if m.get("bot") == "e2e-bot" and m.get("text") == text), None)
                        if match:
                            with state.lock:
                                state.verifications["team_chat_send"] = {"ok": True, "id": match["id"], "text": text}
                            return self.send_json(200, {"ok": True, "id": match["id"]})
                    time.sleep(0.25)
                return self.send_json(500, {"ok": False, "error": "UI message did not reach Team chat"})

            if parsed.path == "/screencap":
                name = (qs.get("name") or [""])[0]
                if name not in ALLOWED_SCREENSHOTS:
                    return self.send_json(400, {"ok": False, "error": f"invalid screenshot name: {name}"})
                try:
                    png = subprocess.check_output(["adb", "exec-out", "screencap", "-p"], timeout=30)
                except Exception as e:
                    return self.send_json(500, {"ok": False, "error": f"adb screencap failed: {e}"})
                if not png.startswith(b"\x89PNG\r\n\x1a\n") or len(png) < 1024:
                    return self.send_json(500, {"ok": False, "error": f"invalid PNG ({len(png)} bytes)"})
                dest = state.out_dir / name
                dest.write_bytes(png)
                with state.lock:
                    state.screenshots[name] = {
                        "path": name,
                        "bytes": len(png),
                        "sha256": hashlib.sha256(png).hexdigest(),
                        "captured_via": "adb exec-out screencap -p",
                    }
                return self.send_json(200, {"ok": True, "name": name, "bytes": len(png)})

            if parsed.path == "/verify-file":
                name = (qs.get("name") or [""])[0]
                code, body = http_call("GET", state.phone_local_url + "/api/phone/files", token=state.phone_token)
                if code != 200 or not isinstance(body, dict):
                    return self.send_json(500, {"ok": False, "error": f"list files failed ({code}): {body}"})
                match = next((f for f in body.get("files", []) if f.get("name") == name), None)
                if not match:
                    return self.send_json(404, {"ok": False, "error": f"file {name} not found on server"})
                fid = match["id"]
                req = urllib.request.Request(
                    state.phone_local_url + f"/api/team/file/{urllib.parse.quote(fid)}",
                    headers={"Authorization": f"Bearer {state.phone_token}"},
                )
                with urllib.request.urlopen(req, timeout=30) as res:
                    content = res.read()
                if not content.startswith(b"%PDF-1.4"):
                    return self.send_json(500, {"ok": False, "error": "downloaded file content mismatch"})
                with state.lock:
                    state.verifications["file_upload"] = {
                        "ok": True,
                        "name": name,
                        "id": fid,
                        "bytes": len(content),
                        "mime": match.get("mime"),
                    }
                return self.send_json(200, {"ok": True, "id": fid, "bytes": len(content)})

            if parsed.path == "/verify-approval":
                appr_id = (qs.get("id") or [""])[0]
                found = None
                for _ in range(40):
                    code, body = http_call("GET", LOCAL_URL + "/api/approvals")
                    if code == 200 and isinstance(body, dict):
                        items = body.get("items", [])
                        found = next((a for a in items if a.get("id") == appr_id), None)
                        if found and found.get("state") == "allowed":
                            break
                    time.sleep(0.25)
                if state.approval_thread is not None:
                    state.approval_thread.join(timeout=15)
                http_call("POST", LOCAL_URL + "/api/approvals", {"enabled": False})
                if not found or found.get("state") != "allowed":
                    return self.send_json(500, {"ok": False, "error": f"approval {appr_id} not allowed: {found}"})
                if (state.approval_thread is None or state.approval_thread.is_alive()
                        or state.approval_writer_status not in range(400, 500)):
                    return self.send_json(500, {"ok": False, "error": "approved writer did not finish with traversal refused"})
                with state.lock:
                    state.verifications["approval_decision"] = {
                        "ok": True,
                        "id": appr_id,
                        "state": found["state"],
                        "writer_http_status": state.approval_writer_status,
                    }
                return self.send_json(200, {"ok": True, "id": appr_id, "state": found["state"]})

            if parsed.path == "/verify-approval-denied":
                appr_id = (qs.get("id") or [""])[0]
                found = None
                for _ in range(40):
                    code, body = http_call("GET", LOCAL_URL + "/api/approvals")
                    if code == 200 and isinstance(body, dict):
                        items = body.get("items", [])
                        found = next((a for a in items if a.get("id") == appr_id), None)
                        if found and found.get("state") == "denied":
                            break
                    time.sleep(0.25)
                if state.approval_thread is not None:
                    state.approval_thread.join(timeout=15)
                http_call("POST", LOCAL_URL + "/api/approvals", {"enabled": False})
                if not found or found.get("state") != "denied":
                    return self.send_json(500, {"ok": False, "error": f"approval {appr_id} not denied: {found}"})
                with state.lock:
                    state.verifications["approval_denied"] = {"ok": True, "id": appr_id, "state": found["state"]}
                return self.send_json(200, {"ok": True, "id": appr_id, "state": found["state"]})

            if parsed.path == "/verify-agent-stopped":
                agent = (qs.get("agent") or [""])[0]
                code, body = http_call("GET", state.phone_local_url + "/api/phone/agents", token=state.phone_token)
                if code != 200 or not isinstance(body, dict):
                    return self.send_json(500, {"ok": False, "error": f"agents list failed ({code}): {body}"})
                stopped = next(
                    (r for r in body.get("runs", []) if r.get("agent") == agent and r.get("status") == "stopped"),
                    None,
                )
                if not stopped:
                    return self.send_json(500, {"ok": False, "error": f"no stopped run for {agent}: {body.get('runs')}"})
                with state.lock:
                    state.verifications["agent_management"] = {
                        "ok": True,
                        "agent": agent,
                        "run_id": stopped.get("id"),
                        "status": stopped.get("status"),
                    }
                return self.send_json(200, {"ok": True, "run_id": stopped.get("id"), "status": stopped.get("status")})

            return self.send_json(404, {"ok": False, "error": "unknown route"})

        def do_POST(self):
            parsed = urllib.parse.urlparse(self.path)
            content_len = int(self.headers.get("Content-Length") or "0")
            raw_body = self.rfile.read(content_len) if content_len > 0 else b"{}"
            try:
                req_json = json.loads(raw_body.decode("utf-8") or "{}")
            except Exception:
                req_json = {}
            if parsed.path == "/seed-computer-file":
                name = "computer-note.txt"
                marker = f"emulator-computer-download-{uuid.uuid4()}"
                content = f"OSminiAI computer-to-phone download E2E payload\nmarker={marker}\n".encode("utf-8")
                code, body = http_call(
                    "POST",
                    state.phone_local_url + "/api/team/post",
                    {
                        "bot": "e2e-bot",
                        "doing": f"Shared {name} from computer ({marker})",
                        "files": [{"name": name, "data": base64.b64encode(content).decode("ascii")}],
                    },
                    token=state.bot_token,
                )
                if code != 200 or not isinstance(body, dict) or not body.get("ok"):
                    return self.send_json(500, {"ok": False, "error": f"seed computer file failed ({code}): {body}"})
                code, listed = http_call("GET", state.phone_local_url + "/api/phone/files", token=state.phone_token)
                if code != 200 or not isinstance(listed, dict):
                    return self.send_json(500, {"ok": False, "error": f"list files after seed failed ({code}): {listed}"})
                match = next(
                    (f for f in listed.get("files", []) if f.get("name") == name and f.get("from") == "agent"),
                    None,
                )
                if not match:
                    return self.send_json(500, {"ok": False, "error": f"seeded file {name} not visible in /api/phone/files"})
                fid = match["id"]
                req = urllib.request.Request(
                    state.phone_local_url + f"/api/team/file/{urllib.parse.quote(fid)}",
                    headers={"Authorization": f"Bearer {state.phone_token}"},
                )
                with urllib.request.urlopen(req, timeout=30) as res:
                    served = res.read()
                if served != content:
                    return self.send_json(500, {"ok": False, "error": "seeded server file bytes mismatch"})
                digest = hashlib.sha256(content).hexdigest()
                with state.lock:
                    state.seeded_download_file = {
                        "id": fid,
                        "name": name,
                        "bytes": content,
                        "sha256": digest,
                        "marker": marker,
                    }
                return self.send_json(
                    200,
                    {"ok": True, "id": fid, "name": name, "bytes": len(content), "sha256": digest, "marker": marker},
                )
            if parsed.path == "/verify-file-download":
                with state.lock:
                    expected = state.seeded_download_file
                if not expected:
                    return self.send_json(400, {"ok": False, "error": "no computer file was seeded"})
                fid = req_json.get("id") or ""
                name = req_json.get("name") or ""
                data_b64 = req_json.get("data_b64") or ""
                if fid != expected["id"] or name != expected["name"]:
                    return self.send_json(400, {"ok": False, "error": f"unexpected file id/name: {fid} / {name}"})
                try:
                    downloaded = base64.b64decode(data_b64.encode("ascii"), validate=True)
                except Exception as e:
                    return self.send_json(400, {"ok": False, "error": f"invalid base64 payload: {e}"})
                req = urllib.request.Request(
                    state.phone_local_url + f"/api/team/file/{urllib.parse.quote(fid)}",
                    headers={"Authorization": f"Bearer {state.phone_token}"},
                )
                with urllib.request.urlopen(req, timeout=30) as res:
                    server_bytes = res.read()
                if downloaded != expected["bytes"] or downloaded != server_bytes:
                    return self.send_json(500, {"ok": False, "error": "downloaded bytes do not match server file"})
                actual_sha256 = hashlib.sha256(downloaded).hexdigest()
                with state.lock:
                    state.verifications["file_download_from_computer"] = {
                        "ok": True,
                        "emulator_evidence_not_physical_phone": True,
                        "id": fid,
                        "name": name,
                        "from": "agent",
                        "bytes": len(downloaded),
                        "sha256": actual_sha256,
                        "matches_server_file": True,
                        "screenshot": "files-download.png",
                    }
                return self.send_json(200, {"ok": True, "id": fid, "bytes": len(downloaded), "sha256": actual_sha256})
            if parsed.path == "/trigger-team-post":
                text = f"emulator-receive-{uuid.uuid4()}"
                code, body = http_call(
                    "POST",
                    state.phone_local_url + "/api/team/post",
                    {"bot": "e2e-bot", "doing": text},
                    token=state.bot_token,
                )
                if code != 200 or not isinstance(body, dict) or not body.get("ok"):
                    return self.send_json(500, {"ok": False, "error": f"Team post failed ({code}): {body}"})
                return self.send_json(200, {"ok": True, "text": text})
            if parsed.path == "/seed-builtin-media":
                import struct, zlib
                def make_png(w, h, rgb):
                    raw = b"".join(b"\x00" + bytes(rgb) * w for _ in range(h))
                    def chunk(tag, data):
                        return struct.pack("!I", len(data)) + tag + data + struct.pack("!I", zlib.crc32(tag + data) & 0xffffffff)
                    return (
                        b"\x89PNG\r\n\x1a\n"
                        + chunk(b"IHDR", struct.pack("!IIBBBBB", w, h, 8, 2, 0, 0, 0))
                        + chunk(b"IDAT", zlib.compress(raw))
                        + chunk(b"IEND", b"")
                    )
                uploads = state.home_dir / "phone-chat-uploads"
                uploads.mkdir(parents=True, exist_ok=True)
                img_path = uploads / "generated-art.png"
                img_path.write_bytes(make_png(120, 80, (155, 107, 255)))
                agents_file = state.home_dir / "agents" / "agents.json"
                rows = json.loads(agents_file.read_text(encoding="utf-8"))
                found = False
                for row in rows:
                    if row.get("agent", {}).get("name") == "Helper Bot":
                        found = True
                        row.setdefault("messages", []).append({
                            "role": "assistant",
                            "content": "Here is your generated image.",
                            "files": [str(img_path)],
                        })
                        break
                if not found:
                    return self.send_json(500, {"ok": False, "error": "Helper Bot not found while seeding media"})
                temp_agents = agents_file.with_suffix(".json.seed-tmp")
                temp_agents.write_text(json.dumps(rows), encoding="utf-8")
                temp_agents.replace(agents_file)
                return self.send_json(200, {"ok": True, "name": "generated-art.png", "path": str(img_path)})

            if parsed.path == "/trigger-approval":
                marker = "emulator-approval-test.txt"
                code, body = http_call("POST", LOCAL_URL + "/api/approvals", {"enabled": True, "timeout_ms": 120000})
                if code != 200:
                    return self.send_json(500, {"ok": False, "error": f"enable approvals failed ({code}): {body}"})

                def trigger_write():
                    c, _ = http_call(
                        "POST",
                        LOCAL_URL + "/v1/vfs/file",
                        {"path": f"../{marker}", "content": "approved-from-emulator"},
                        timeout=130,
                    )
                    state.approval_writer_status = c

                t = threading.Thread(target=trigger_write, daemon=True)
                state.approval_thread = t
                t.start()

                for _ in range(80):
                    code, body = http_call("GET", LOCAL_URL + "/api/approvals")
                    if code == 200 and isinstance(body, dict):
                        pending = next(
                            (
                                a
                                for a in body.get("pending", [])
                                if a.get("state") == "pending" and marker in a.get("summary", "")
                            ),
                            None,
                        )
                        if pending:
                            return self.send_json(
                                200,
                                {"ok": True, "id": pending["id"], "marker": marker, "summary": pending.get("summary", "")},
                            )
                    time.sleep(0.25)
                return self.send_json(500, {"ok": False, "error": "pending approval did not appear on server"})
            return self.send_json(404, {"ok": False, "error": "unknown route"})

    return Handler


def parse_android_test_xml(android_dir: Path):
    results_root = android_dir / "app" / "build" / "outputs" / "androidTest-results" / "connected"
    suites = []
    if not results_root.exists():
        return suites
    for path in sorted(results_root.rglob("TEST-*.xml")):
        root = ET.parse(path).getroot()
        cases = []
        for case in root.iter("testcase"):
            state = "passed"
            if case.find("failure") is not None or case.find("error") is not None:
                state = "failed"
            elif case.find("skipped") is not None:
                state = "skipped"
            cases.append({"name": case.get("name"), "classname": case.get("classname"), "result": state})
        suites.append({
            "suite": root.get("name"),
            "file": str(path.relative_to(android_dir)),
            "tests": int(root.get("tests", 0)),
            "failures": int(root.get("failures", 0)),
            "errors": int(root.get("errors", 0)),
            "skipped": int(root.get("skipped", 0)),
            "cases": cases,
        })
    return suites


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", required=True)
    parser.add_argument("--work-dir", required=True)
    parser.add_argument("--android-dir", required=True)
    parser.add_argument("--out-dir", required=True)
    args = parser.parse_args()

    bin_path = str(Path(args.bin).resolve())
    work_dir = Path(args.work_dir).resolve()
    android_dir = Path(args.android_dir).resolve()
    out_dir = Path(args.out_dir).resolve()
    shutil.rmtree(work_dir, ignore_errors=True)
    home = work_dir / "home"
    home.mkdir(parents=True)
    out_dir.mkdir(parents=True, exist_ok=True)

    wait_for_emulator()
    emu_meta = emulator_info()

    env = dict(os.environ, OSMINIAI_FEED_BIND="127.0.0.1")
    env.pop("OSMINIAI_AGENT_COMMAND", None)
    log_path = work_dir / "server.log"
    log_file = open(log_path, "w")
    server = subprocess.Popen(
        [bin_path, "--home", str(home), "--no-mini", "--no-update-check", "serve", "--bind", f"127.0.0.1:{LOCAL_PORT}"],
        stdout=log_file,
        stderr=subprocess.STDOUT,
        env=env,
        start_new_session=True,
    )
    helper_server = None
    problems = []
    gradle_rc = 1
    host_grant_check = {}
    helper_state = None

    try:
        for _ in range(120):
            try:
                urllib.request.urlopen(LOCAL_URL + "/health", timeout=2).read()
                break
            except Exception:
                if server.poll() is not None:
                    raise SystemExit("osminiai server exited early:\n" + log_path.read_text(errors="replace"))
                time.sleep(0.5)
        else:
            raise SystemExit("osminiai server did not become healthy")

        status, invite = http_call("POST", LOCAL_URL + "/api/team/phone-invite", {})
        if status != 200 or not isinstance(invite, dict) or not invite.get("token"):
            raise SystemExit(f"phone-invite failed ({status}): {invite}")
        token = invite["token"]
        print(f"::add-mask::{token}", flush=True)

        status, remote = http_call("GET", LOCAL_URL + "/api/companion/remote")
        phone_port = remote.get("port") if isinstance(remote, dict) else None
        if status != 200 or not phone_port:
            raise SystemExit(f"phone listener did not start ({status}): {remote}")
        phone_local_url = f"http://127.0.0.1:{phone_port}"
        phone_emu_url = f"http://10.0.2.2:{phone_port}"

        # 1. Confirm existing/new paired phone gets 403 on approvals & agents BEFORE host grant.
        before_approvals, _ = http_call("GET", phone_local_url + "/api/phone/approvals", token=token)
        before_agents, _ = http_call("GET", phone_local_url + "/api/phone/agents", token=token)
        host_grant_check["before_grant"] = {"approvals_http": before_approvals, "agents_http": before_agents}
        if before_approvals != 403 or before_agents != 403:
            problems.append(f"expected 403 before host grant, got approvals={before_approvals} agents={before_agents}")

        # 2. Explicitly grant owner approval/agent rights on the host computer.
        grant = subprocess.run(
            [bin_path, "--home", str(home), "host", "phone-control", "allow"],
            env=env, capture_output=True, text=True, check=False,
        )
        if grant.returncode != 0:
            raise SystemExit(f"osminiai host phone-control allow failed: {grant.stdout}\n{grant.stderr}")
        after_approvals, _ = http_call("GET", phone_local_url + "/api/phone/approvals", token=token)
        after_agents, _ = http_call("GET", phone_local_url + "/api/phone/agents", token=token)
        host_grant_check["after_grant"] = {"approvals_http": after_approvals, "agents_http": after_agents}
        if after_approvals != 200 or after_agents != 200:
            problems.append(f"expected 200 after host grant, got approvals={after_approvals} agents={after_agents}")

        # 3. Seed bot for Files tab, bot token for /api/team/post, and DemoAgent for Agents tab.
        code, body = http_call("POST", LOCAL_URL + "/api/team/route", {"bot": "e2e-bot", "on": False})
        if code != 200:
            raise SystemExit(f"failed to register e2e-bot ({code}): {body}")
        code, team_state = http_call("POST", LOCAL_URL + "/api/team", {"action": "rotate"})
        bot_token = team_state.get("token") if isinstance(team_state, dict) else None
        if code != 200 or not bot_token:
            raise SystemExit(f"failed to create team bot token ({code}): {team_state}")
        print(f"::add-mask::{bot_token}", flush=True)
        py_exe = os.path.realpath(sys.executable)
        template = f"{py_exe} -c 'import time, sys; print(sys.argv[1], flush=True); time.sleep(60)' {{task}}"
        code, body = http_call("POST", LOCAL_URL + "/api/companion/custom", {"name": "DemoAgent", "template": template})
        if code != 200:
            raise SystemExit(f"failed to register DemoAgent ({code}): {body}")

        # Build osmphone1.<base64url> invite carrying the emulator-reachable host 10.0.2.2:<port>.
        invite_payload = json.dumps({"v": 1, "urls": [phone_emu_url], "token": token}, separators=(",", ":")).encode("utf-8")
        invite_code = "osmphone1." + base64.urlsafe_b64encode(invite_payload).decode("ascii").rstrip("=")
        print(f"::add-mask::{invite_code}", flush=True)

        # 4. Start helper HTTP server for screencap & server-side verification.
        # Start lightweight mock OpenAI-compatible LLM server for built-in agent E2E chat.
        class MockLlmHandler(http.server.BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                pass
            def do_POST(self):
                length = int(self.headers.get("Content-Length") or "0")
                raw = self.rfile.read(length) if length > 0 else b"{}"
                try:
                    payload = json.loads(raw.decode("utf-8"))
                except Exception:
                    payload = {}
                msgs = payload.get("messages") or []
                last_user = ""
                for m in reversed(msgs):
                    if m.get("role") == "user":
                        last_user = str(m.get("content") or "")
                        break
                reply_text = f"Mock reply from Helper Bot: got '{last_user[:80]}'"
                resp = json.dumps({
                    "id": "chatcmpl-mock",
                    "object": "chat.completion",
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": reply_text}, "finish_reason": "stop"}],
                }).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(resp)))
                self.end_headers()
                self.wfile.write(resp)

        mock_llm_server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), MockLlmHandler)
        mock_llm_port = mock_llm_server.server_address[1]
        threading.Thread(target=mock_llm_server.serve_forever, daemon=True).start()

        code, body = http_call("POST", LOCAL_URL + "/api/agents", {
            "name": "Helper Bot",
            "description": "Built-in assistant for E2E chat",
            "model": "mock-mini-chat",
            "base_url": f"http://127.0.0.1:{mock_llm_port}/v1",
            "tool_mode": "off",
            "private": False,
        })
        if code != 200:
            raise SystemExit(f"failed to seed Helper Bot ({code}): {body}")

        helper_state = HelperState(out_dir, phone_local_url, token, bot_token, home)
        helper_server = http.server.ThreadingHTTPServer(("127.0.0.1", HELPER_PORT), make_helper_handler(helper_state))
        helper_thread = threading.Thread(target=helper_server.serve_forever, daemon=True)
        helper_thread.start()

        # 5. Run real instrumented test inside the Android emulator.
        gradle_cmd = [
            "./gradlew",
            "--no-daemon",
            "--stacktrace",
            "connectedDebugAndroidTest",
            "-Pandroid.testInstrumentationRunnerArguments.class=org.osminiai.mini.OwnerEmulatorE2eTest",
            f"-Pandroid.testInstrumentationRunnerArguments.phone_url={phone_emu_url}",
            f"-Pandroid.testInstrumentationRunnerArguments.phone_token={token}",
            f"-Pandroid.testInstrumentationRunnerArguments.invite_code={invite_code}",
            f"-Pandroid.testInstrumentationRunnerArguments.helper_url=http://10.0.2.2:{HELPER_PORT}",
        ]
        res = subprocess.run(gradle_cmd, cwd=str(android_dir), check=False)
        gradle_rc = res.returncode
        if gradle_rc != 0:
            problems.append(f"connectedDebugAndroidTest exited with code {gradle_rc}")
    except (Exception, SystemExit) as exc:
        problems.append(f"emulator E2E runner failed: {exc}")
    finally:
        if helper_server is not None:
            helper_server.shutdown()
            helper_server.server_close()
        try:
            logcat = adb("logcat", "-d", check=False, timeout=30).stdout
            (out_dir / "logcat.txt").write_bytes(logcat)
        except Exception:
            pass
        server.terminate()
        try:
            server.wait(timeout=10)
        except Exception:
            server.kill()
        log_file.close()
        if log_path.is_file():
            shutil.copy2(log_path, out_dir / "server.log")

    suites = parse_android_test_xml(android_dir)
    if not suites:
        problems.append("no Android instrumented test XML reports found")
    for s in suites:
        if s["failures"] or s["errors"] or s["skipped"] or s["tests"] == 0:
            problems.append(
                f"suite {s['suite']}: tests={s['tests']} failures={s['failures']} errors={s['errors']} skipped={s['skipped']}"
            )
    screenshots = helper_state.screenshots if helper_state else {}
    coverage = emulator_coverage(suites)
    for name, evidence in coverage.items():
        if not evidence["ok"]:
            problems.append(f"required emulator coverage did not pass: {name}")
    for req_shot in REQUIRED_SCREENSHOTS:
        if req_shot not in screenshots or not (out_dir / req_shot).is_file():
            problems.append(f"missing required emulator screenshot: {req_shot}")

    report = {
        "emulator_evidence_not_physical_phone": True,
        "evidence_kind": "android_emulator_only_not_physical_phone",
        "coverage": coverage,
        "notification_coverage_method": "MessageDiffTracker with live Team posts: baseline suppression, new post detection, repeat-poll deduplication",
        "disclaimer": (
            "These screenshots and instrumented test results were produced on a headless x86_64 "
            "Android emulator (Google-free AOSP default image) in CI, NOT a real physical phone."
        ),
        "emulator": emu_meta,
        "host_grant_verification": host_grant_check,
        "verifications": helper_state.verifications if helper_state else {},
        "screenshots": screenshots,
        "instrumented_tests": suites,
        "gradle_exit_code": gradle_rc,
        "problems": problems,
    }
    (out_dir / "emulator-e2e-report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"evidence_kind": report["evidence_kind"], "screenshots": list(screenshots.keys()), "problems": problems}, indent=2))
    sys.exit(1 if problems else 0)


def emulator_coverage(suites):
    cases = [case for suite in suites for case in suite["cases"]
             if case["classname"] == "org.osminiai.mini.OwnerEmulatorE2eTest"]
    return {
        feature: {
            "test": test,
            "ok": any(case["name"] == test and case["result"] == "passed" for case in cases)
                and not any(case["name"] == test and case["result"] != "passed" for case in cases),
        }
        for feature, test in REQUIRED_TESTS.items()
    }


if __name__ == "__main__":
    main()
