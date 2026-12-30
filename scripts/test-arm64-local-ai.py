#!/usr/bin/env python3
"""Focused Linux ARM64 e2e test for portable Node/Ollama installs, local AI, and file send."""
import hashlib
import json
import os
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

TINY_MODELS = ("smollm2:135m", "qwen2.5:0.5b")

# Never route local 127.0.0.1 HTTP calls through environment proxies.
LOCAL_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def pick_free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def req_json(url, body=None, timeout=120):
    data = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    request = urllib.request.Request(
        url,
        data=data,
        headers=headers,
        method="POST" if data is not None else "GET",
    )
    with LOCAL_OPENER.open(request, timeout=timeout) as resp:
        raw = resp.read().decode("utf-8", errors="replace")
        return resp.status, json.loads(raw)


def req_bytes(url, timeout=60):
    request = urllib.request.Request(url, method="GET")
    with LOCAL_OPENER.open(request, timeout=timeout) as resp:
        return resp.status, resp.read(), dict(resp.headers.items())


def wait_http_ok(url, proc=None, timeout=45):
    end = time.monotonic() + timeout
    last_err = None
    while time.monotonic() < end:
        if proc is not None and proc.poll() is not None:
            raise RuntimeError(f"process exited early with code {proc.returncode} before {url} became ready")
        try:
            with LOCAL_OPENER.open(url, timeout=2) as resp:
                if resp.status == 200:
                    return True
        except Exception as exc:
            last_err = exc
            time.sleep(0.3)
    raise RuntimeError(f"timed out waiting for {url}: {last_err}")


def tail_file(path, limit=1500):
    try:
        text = Path(path).read_text(encoding="utf-8", errors="replace")
        return text[-limit:]
    except OSError:
        return ""


def stop_proc(proc, timeout=10):
    if proc is None or proc.poll() is not None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        proc.kill()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass


def find_installed_binary(exe_path, home, tool_name, env):
    p_list = subprocess.run(
        [str(exe_path), "--home", str(home), "--no-update-check", "tools", "list"],
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    if p_list.returncode == 0 and p_list.stdout.strip():
        try:
            installed = json.loads(p_list.stdout)
            for item in installed:
                if item.get("name") == tool_name and item.get("binary"):
                    candidate = Path(item["binary"])
                    if candidate.is_file() and os.access(candidate, os.X_OK):
                        return candidate
        except ValueError:
            pass
    tool_dir = home / "tools" / tool_name
    if tool_dir.exists():
        for p in tool_dir.rglob(tool_name):
            if p.is_file() and os.access(p, os.X_OK):
                return p
    return None


def main():
    if len(sys.argv) < 3:
        raise SystemExit(f"Usage: {sys.argv[0]} <osminiai-bin> <out-dir> [home-dir]")

    exe_path = Path(sys.argv[1]).resolve()
    out_dir = Path(sys.argv[2]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    home_dir = Path(sys.argv[3]).resolve() if len(sys.argv) > 3 else (out_dir / "home")
    home_dir.mkdir(parents=True, exist_ok=True)

    uname_m = os.uname().machine
    version_out = subprocess.check_output([str(exe_path), "--version"], text=True).strip()

    # Strictly zero GITHUB_TOKEN / GH_TOKEN and zero sudo for portable installs and runtime tests.
    base_env = {
        k: v
        for k, v in os.environ.items()
        if k not in ("GITHUB_TOKEN", "GH_TOKEN")
    }
    base_env["OSMINIAI_HOME"] = str(home_dir)

    report = {
        "pass": False,
        "exe": str(exe_path),
        "version": version_out,
        "uname_m": uname_m,
        "euid": os.geteuid() if hasattr(os, "geteuid") else None,
        "github_token_stripped": True,
        "used_sudo": False,
        "checks": {
            "portable_installs": {"pass": False},
            "local_ai": {"pass": False},
            "file_send": {"pass": False},
        },
    }

    ollama_proc = None
    ui_proc = None
    ollama_log = out_dir / "ollama-serve.log"
    ui_log = out_dir / "ui-server.log"

    try:
        # 1. #16 ARM64 portable installs (zero GITHUB_TOKEN, zero sudo)
        install_report = report["checks"]["portable_installs"]

        t0 = time.monotonic()
        p_node = subprocess.run(
            [str(exe_path), "--home", str(home_dir), "--no-update-check", "tools", "install", "node"],
            env=base_env,
            capture_output=True,
            text=True,
            timeout=300,
        )
        node_elapsed = round(time.monotonic() - t0, 3)
        node_bin = find_installed_binary(exe_path, home_dir, "node", base_env)
        node_ver = ""
        node_arch = ""
        if node_bin is not None:
            p_nv = subprocess.run([str(node_bin), "--version"], capture_output=True, text=True, timeout=30)
            node_ver = (p_nv.stdout or p_nv.stderr).strip().splitlines()[0] if (p_nv.stdout or p_nv.stderr).strip() else ""
            p_na = subprocess.run([str(node_bin), "-p", "process.arch"], capture_output=True, text=True, timeout=30)
            node_arch = p_na.stdout.strip()
        node_ok = (
            p_node.returncode == 0
            and node_bin is not None
            and node_ver.startswith("v")
            and node_arch in ("arm64", "x64")
        )
        install_report["node"] = {
            "pass": node_ok,
            "install_exit": p_node.returncode,
            "binary": str(node_bin) if node_bin else None,
            "version": node_ver,
            "arch": node_arch,
            "elapsed_s": node_elapsed,
            "stderr_tail": p_node.stderr[-800:],
        }
        print(f"[{'PASS' if node_ok else 'FAIL'}] node install ({node_elapsed}s): ver={node_ver!r} arch={node_arch!r}")

        t0 = time.monotonic()
        p_oll = subprocess.run(
            [str(exe_path), "--home", str(home_dir), "--no-update-check", "tools", "install", "ollama"],
            env=base_env,
            capture_output=True,
            text=True,
            timeout=900,
        )
        oll_elapsed = round(time.monotonic() - t0, 3)
        oll_bin = find_installed_binary(exe_path, home_dir, "ollama", base_env)
        oll_ver = ""
        oll_ver_exit = None
        if oll_bin is not None:
            p_ov = subprocess.run(
                [str(oll_bin), "--version"],
                capture_output=True,
                text=True,
                timeout=30,
            )
            oll_ver_exit = p_ov.returncode
            combined_ov = (p_ov.stdout + "\n" + p_ov.stderr).strip()
            oll_ver = next(
                (line.strip() for line in combined_ov.splitlines() if "ollama version" in line.lower()),
                combined_ov.splitlines()[-1].strip() if combined_ov else "",
            )
        oll_ok = (
            p_oll.returncode == 0
            and oll_bin is not None
            and oll_ver_exit == 0
            and bool(oll_ver)
        )
        install_report["ollama"] = {
            "pass": oll_ok,
            "install_exit": p_oll.returncode,
            "binary": str(oll_bin) if oll_bin else None,
            "version": oll_ver,
            "version_exit": oll_ver_exit,
            "elapsed_s": oll_elapsed,
            "stderr_tail": p_oll.stderr[-800:],
        }
        install_report["pass"] = node_ok and oll_ok
        print(f"[{'PASS' if oll_ok else 'FAIL'}] ollama install ({oll_elapsed}s): ver={oll_ver!r}")

        # 2. #4 ARM64 local AI with a tiny Ollama model
        ai_report = report["checks"]["local_ai"]
        selected_model = None
        oll_port = pick_free_port()
        oll_endpoint = f"http://127.0.0.1:{oll_port}"
        models_dir = out_dir / "ollama-models"
        models_dir.mkdir(parents=True, exist_ok=True)

        if oll_bin is not None:
            try:
                oll_env = dict(base_env)
                oll_env["OLLAMA_HOST"] = f"127.0.0.1:{oll_port}"
                oll_env["OLLAMA_MODELS"] = str(models_dir)
                oll_log_f = open(ollama_log, "w", encoding="utf-8")
                try:
                    ollama_proc = subprocess.Popen(
                        [str(oll_bin), "serve"],
                        env=oll_env,
                        stdout=oll_log_f,
                        stderr=subprocess.STDOUT,
                    )
                finally:
                    oll_log_f.close()

                wait_http_ok(oll_endpoint + "/api/tags", proc=ollama_proc, timeout=60)
                ai_report["endpoint"] = oll_endpoint
                ai_report["models_dir"] = str(models_dir)

                pull_attempts = []
                for candidate in TINY_MODELS:
                    t_pull = time.monotonic()
                    p_pull = subprocess.run(
                        [str(oll_bin), "pull", candidate],
                        env=oll_env,
                        capture_output=True,
                        text=True,
                        timeout=420,
                    )
                    dt_pull = round(time.monotonic() - t_pull, 3)
                    pull_attempts.append({
                        "model": candidate,
                        "exit": p_pull.returncode,
                        "elapsed_s": dt_pull,
                        "stderr_tail": (p_pull.stderr or p_pull.stdout)[-400:],
                    })
                    if p_pull.returncode == 0:
                        selected_model = candidate
                        break
                ai_report["pull_attempts"] = pull_attempts
                ai_report["model"] = selected_model

                if not selected_model:
                    raise RuntimeError(f"failed to pull any tiny model: {pull_attempts}")

                tags_status, tags_data = req_json(oll_endpoint + "/api/tags", timeout=30)
                pulled_names = [m.get("name", "") for m in tags_data.get("models", [])]
                ai_report["tags_status"] = tags_status
                ai_report["tags_models"] = pulled_names

                # Real short non-streaming generation
                t_gen = time.monotonic()
                gen_status, gen_data = req_json(
                    oll_endpoint + "/api/generate",
                    {
                        "model": selected_model,
                        "prompt": "Reply with only the word READY",
                        "stream": False,
                    },
                    timeout=240,
                )
                dt_gen = round(time.monotonic() - t_gen, 3)
                gen_text = (gen_data.get("response") or "").strip()
                ai_report["generate"] = {
                    "http_status": gen_status,
                    "done": bool(gen_data.get("done")),
                    "response": gen_text,
                    "contains_ready": "ready" in gen_text.lower(),
                    "elapsed_s": dt_gen,
                }
                print(f"[INFO] ollama generate ({selected_model}, {dt_gen}s): {gen_text!r}")

                # Configure and verify osminiai CLI local-AI status
                p_cfg = subprocess.run(
                    [
                        str(exe_path),
                        "--home", str(home_dir),
                        "--no-update-check",
                        "ai", "config",
                        "--enable",
                        "--endpoint", oll_endpoint,
                        "--model", selected_model,
                    ],
                    env=base_env,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                p_stat = subprocess.run(
                    [str(exe_path), "--home", str(home_dir), "--no-update-check", "ai", "status"],
                    env=base_env,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                cli_status_json = {}
                if p_stat.returncode == 0 and p_stat.stdout.strip():
                    cli_status_json = json.loads(p_stat.stdout)
                ai_report["cli_config_exit"] = p_cfg.returncode
                ai_report["cli_status_exit"] = p_stat.returncode
                ai_report["cli_status"] = cli_status_json
            except Exception as exc:
                ai_report["error"] = f"{type(exc).__name__}: {exc}"
                print(f"[FAIL] local_ai setup/generate: {ai_report['error']}", file=sys.stderr)
        else:
            ai_report["error"] = "skipped because portable ollama install failed"

        # 3. Start osminiai ui on a local port for BOTH UI local-AI discovery/status AND #4 ARM64 file send
        send_report = report["checks"]["file_send"]
        ws_dir = home_dir / "sessions" / "default" / "workspace"
        ws_dir.mkdir(parents=True, exist_ok=True)
        send_filename = "arm64-send-test.txt"
        send_payload = (
            "Hello from Linux ARM64 Send test\n"
            f"arch={uname_m}\n"
            "verify=byte-exact-roundtrip\n"
        ).encode("utf-8")
        send_sha256 = hashlib.sha256(send_payload).hexdigest()
        (ws_dir / send_filename).write_bytes(send_payload)

        ui_port = pick_free_port()
        uibase = f"http://127.0.0.1:{ui_port}"
        ui_env = dict(base_env)
        if selected_model:
            ui_env["OSMINIAI_OLLAMA_MODEL"] = selected_model
            ui_env["OLLAMA_HOST"] = f"127.0.0.1:{oll_port}"
            ui_env["OLLAMA_MODELS"] = str(models_dir)

        ui_log_f = open(ui_log, "w", encoding="utf-8")
        try:
            ui_proc = subprocess.Popen(
                [
                    str(exe_path),
                    "--home", str(home_dir),
                    "--no-update-check",
                    "--no-mini",
                    "ui",
                    "--bind", f"127.0.0.1:{ui_port}",
                    "--no-open",
                ],
                env=ui_env,
                stdout=ui_log_f,
                stderr=subprocess.STDOUT,
            )
        finally:
            ui_log_f.close()

        wait_http_ok(uibase + "/health", proc=ui_proc, timeout=45)

        # Verify UI local-AI status & companion Ollama discovery while ollama serve is running
        if selected_model:
            ui_ai_http, ui_ai_body = req_json(uibase + "/api/local-ai/status", timeout=30)
            ui_local_ai = ui_ai_body.get("local_ai", {})
            ai_report["ui_local_ai_status"] = {
                "http_status": ui_ai_http,
                "body": ui_ai_body,
            }

            # Set generous CPU timeout_ms=30000 and call OSminiAI's own /api/local-ai/summarize endpoint
            cfg_http, cfg_body = req_json(
                uibase + "/api/local-ai/config",
                {
                    "enabled": True,
                    "auto_detect": True,
                    "endpoint": oll_endpoint,
                    "model": selected_model,
                    "timeout_ms": 30000,
                },
                timeout=30,
            )
            sample_text = (
                "The pottery studio finished firing 14 Art Deco vases at cone 6 overnight. "
                "Three pieces have cobalt glaze drips and need light sanding before photographing for the catalog."
            )
            pre_log_now = Path(ollama_log).read_text(encoding="utf-8", errors="replace") if Path(ollama_log).is_file() else ""
            pre_200 = sum(1 for ln in pre_log_now.splitlines() if "/api/generate" in ln and " 200 " in ln)
            t_sum = time.monotonic()
            sum_http, sum_body = req_json(
                uibase + "/api/local-ai/summarize",
                {"text": sample_text},
                timeout=60,
            )
            dt_sum = round(time.monotonic() - t_sum, 3)
            summary_text = (sum_body.get("summary") or "").strip()
            oll_log_now = Path(ollama_log).read_text(encoding="utf-8", errors="replace") if Path(ollama_log).is_file() else ""
            oll_lines = oll_log_now.splitlines()
            gen_500_lines = [ln for ln in oll_lines if "/api/generate" in ln and " 500 " in ln]
            gen_500_ctx = [
                "\n".join(oll_lines[max(0, i - 6):i + 1])
                for i, ln in enumerate(oll_lines)
                if "/api/generate" in ln and " 500 " in ln
            ]
            gen_200_lines = [ln for ln in oll_lines if "/api/generate" in ln and " 200 " in ln]
            gen_200_delta = len(gen_200_lines) - pre_200
            used_fallback = (not summary_text) or (gen_200_delta < 1)
            ai_report["through_osminiai_summarize"] = {
                "config_http_status": cfg_http,
                "http_status": sum_http,
                "ok": bool(sum_body.get("ok")),
                "summary": summary_text,
                "used_static_fallback": used_fallback,
                "elapsed_s": dt_sum,
                "ollama_generate_200_before": pre_200,
                "ollama_generate_200_count": len(gen_200_lines),
                "ollama_generate_200_delta": gen_200_delta,
                "ollama_generate_500_count": len(gen_500_lines),
                "ollama_generate_500_lines": gen_500_lines[-5:],
                "ollama_generate_500_context": gen_500_ctx[:3],
            }
            print(
                f"[INFO] through-OSminiAI /api/local-ai/summarize ({dt_sum}s): "
                f"summary={summary_text!r} fallback={used_fallback} gen200_delta={gen_200_delta} gen200={len(gen_200_lines)} gen500={len(gen_500_lines)}"
            )

            launch_http, launch_body = req_json(uibase + "/api/companion/launch", timeout=30)
            ollama_agent = next(
                (a for a in launch_body.get("agents", []) if a.get("cli") == "ollama"),
                None,
            )
            ai_report["companion_discovery"] = {
                "http_status": launch_http,
                "ollama_agent": ollama_agent,
            }

            cli_st = ai_report.get("cli_status", {})
            gen = ai_report.get("generate", {})
            ai_ok = (
                bool(selected_model)
                and any(selected_model.split(":")[0] in name for name in ai_report.get("tags_models", []))
                and gen.get("http_status") == 200
                and gen.get("done") is True
                and bool(gen.get("response"))
                and ai_report.get("cli_config_exit") == 0
                and ai_report.get("cli_status_exit") == 0
                and cli_st.get("enabled") is True
                and cli_st.get("reachable") is True
                and cli_st.get("model") == selected_model
                and ui_ai_http == 200
                and ui_local_ai.get("enabled") is True
                and ui_local_ai.get("reachable") is True
                and ui_local_ai.get("model") == selected_model
                and ollama_agent is not None
                and ollama_agent.get("launchable") is True
                and sum_http == 200
                and bool(summary_text)
                and not used_fallback
                and len(gen_200_lines) >= 2
                and len(gen_500_lines) == 0
            )
            ai_report["pass"] = ai_ok
            print(
                f"[{'PASS' if ai_ok else 'FAIL'}] local_ai: model={selected_model} "
                f"cli_reachable={cli_st.get('reachable')} ui_reachable={ui_local_ai.get('reachable')} "
                f"companion_launchable={ollama_agent.get('launchable') if ollama_agent else None}"
            )

        # #4 ARM64 file send via POST /api/share/send + download verification
        send_status, sent_team = req_json(
            uibase + "/api/share/send",
            {
                "source": {
                    "kind": "workspace",
                    "session": "default",
                    "paths": [send_filename],
                },
                "target": {"kind": "team"},
                "confirm": True,
                "request_id": "arm64-send-team-1",
            },
            timeout=60,
        )
        msg_id = sent_team.get("message_id")
        chat_status, chat_data = req_json(uibase + "/api/team/chat", timeout=30)
        matched_post = next(
            (p for p in chat_data.get("posts", []) if p.get("id") == msg_id),
            None,
        )
        attached_file = (matched_post.get("files") or [None])[0] if matched_post else None
        team_file_id = attached_file.get("id") if attached_file else None

        team_dl_status = None
        team_dl_sha256 = None
        team_dl_bytes = 0
        if team_file_id:
            team_dl_status, team_dl_data, _ = req_bytes(
                f"{uibase}/api/team/file/{urllib.parse.quote(team_file_id, safe='')}",
                timeout=30,
            )
            team_dl_bytes = len(team_dl_data)
            team_dl_sha256 = hashlib.sha256(team_dl_data).hexdigest()

        # Also verify GET /api/share/download for both the workspace source and the sent team_file
        ws_src = urllib.parse.quote(
            json.dumps({"kind": "workspace", "session": "default", "paths": [send_filename]}),
            safe="",
        )
        share_ws_status, share_ws_data, _ = req_bytes(
            f"{uibase}/api/share/download?source={ws_src}",
            timeout=30,
        )
        share_ws_sha256 = hashlib.sha256(share_ws_data).hexdigest()

        share_team_status = None
        share_team_sha256 = None
        if team_file_id:
            tf_src = urllib.parse.quote(
                json.dumps({"kind": "team_file", "id": team_file_id}),
                safe="",
            )
            share_team_status, share_team_data, _ = req_bytes(
                f"{uibase}/api/share/download?source={tf_src}",
                timeout=30,
            )
            share_team_sha256 = hashlib.sha256(share_team_data).hexdigest()

        send_ok = (
            send_status == 200
            and sent_team.get("state") == "sent"
            and sent_team.get("duplicate") is False
            and bool(msg_id)
            and chat_status == 200
            and attached_file is not None
            and attached_file.get("name") == send_filename
            and team_dl_status == 200
            and team_dl_sha256 == send_sha256
            and share_ws_status == 200
            and share_ws_sha256 == send_sha256
            and share_team_status == 200
            and share_team_sha256 == send_sha256
        )
        send_report.update({
            "pass": send_ok,
            "ui_url": uibase,
            "source_file": send_filename,
            "expected_bytes": len(send_payload),
            "expected_sha256": send_sha256,
            "send_http_status": send_status,
            "sent_team": sent_team,
            "team_attachment": attached_file,
            "team_file_download": {
                "http_status": team_dl_status,
                "bytes": team_dl_bytes,
                "sha256": team_dl_sha256,
                "matches": team_dl_sha256 == send_sha256,
            },
            "share_download_workspace": {
                "http_status": share_ws_status,
                "bytes": len(share_ws_data),
                "sha256": share_ws_sha256,
                "matches": share_ws_sha256 == send_sha256,
            },
            "share_download_team_file": {
                "http_status": share_team_status,
                "sha256": share_team_sha256,
                "matches": share_team_sha256 == send_sha256,
            },
        })
        print(
            f"[{'PASS' if send_ok else 'FAIL'}] file_send: msg_id={msg_id!r} "
            f"team_file={team_file_id!r} sha_match={team_dl_sha256 == send_sha256}"
        )

    except Exception as exc:
        report["error"] = f"{type(exc).__name__}: {exc}"
        print(f"[ERROR] {report['error']}", file=sys.stderr)
    finally:
        stop_proc(ui_proc)
        stop_proc(ollama_proc)
        if ollama_log.exists():
            report["ollama_serve_log_tail"] = tail_file(ollama_log)
        if ui_log.exists():
            report["ui_server_log_tail"] = tail_file(ui_log)

        report["pass"] = (
            report.get("error") is None
            and uname_m in ("aarch64", "x86_64")
            and all(c.get("pass") is True for c in report["checks"].values())
        )
        report_path = out_dir / "arm64-local-ai-report.json"
        report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(json.dumps(report, indent=2))

    sys.exit(0 if report["pass"] else 1)


if __name__ == "__main__":
    main()
