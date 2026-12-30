#!/usr/bin/env python3
"""Two-node test of the server link: pairing, send/pull of small and large files,
interrupted transfers that resume, checksum checks, folder sync with conflicts,
backup, auth and path checks, and the AI guides."""
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

BIN = str(Path(sys.argv[1]).resolve())
W = Path(sys.argv[2]).resolve()
shutil.rmtree(W, ignore_errors=True)
A, B = W / "nodeA", W / "nodeB"
A.mkdir(parents=True)
B.mkdir(parents=True)
FEED = "7429"
results = []


def cli(home, *args, check=True, env=None):
    e = dict(os.environ)
    if env:
        e.update(env)
    p = subprocess.run([BIN, "--home", str(home), *args], capture_output=True, text=True, env=e)
    if check and p.returncode != 0:
        raise SystemExit(f"command {args} failed ({p.returncode}): {p.stdout} {p.stderr}")
    return p


def ok(name, cond, detail=""):
    results.append({"check": name, "pass": bool(cond), "detail": detail})
    print(("[PASS] " if cond else "[FAIL] ") + name + (f" - {detail}" if detail else ""), flush=True)
    if not cond:
        finish(1)


def sha(p):
    return hashlib.sha256(Path(p).read_bytes()).hexdigest()


def finish(code):
    (W / "report.json").write_text(json.dumps(results, indent=1))
    sys.exit(code)


def main():
    cli(A, "servers", "name", "--name", "server-a", "--role", "spare-server", "--json")
    cli(B, "servers", "name", "--name", "pc-b", "--json")
    # Node A runs the dashboard server, which starts the Team feed on loopback.
    cli(A, "servers", "link-code", "--json")
    env = dict(os.environ, OSMINIAI_FEED_BIND="127.0.0.1")
    srv = subprocess.Popen([BIN, "--home", str(A), "--no-mini", "--no-update-check", "serve", "--bind", "127.0.0.1:17430"],
                           stdout=open(W / "a.log", "w"), stderr=subprocess.STDOUT, env=env)
    try:
        code_file = A / "servers" / "link-code.txt"
        for _ in range(60):
            try:
                urllib.request.urlopen(f"http://127.0.0.1:{FEED}/api/servers/link/info", timeout=2)
            except urllib.error.HTTPError:
                break
            except Exception:
                time.sleep(1)
        p = cli(B, "servers", "add", "--name", "server-a", "--code-file", str(code_file), "--url", f"http://127.0.0.1:{FEED}", "--kind", "spare", "--json", check=False)
        ok("pair PC with server using the link code", p.returncode == 0, p.stdout.strip()[:200] + p.stderr.strip()[:200])
        lst = json.loads(cli(B, "servers", "list", "--json").stdout)
        ok("list shows the server online", lst["servers"] and lst["servers"][0]["online"])

        # files
        src = B / "agents" / "demo"
        src.mkdir(parents=True)
        (src / "small.txt").write_text("small file\n")
        (src / "empty.txt").write_bytes(b"")
        (src / "big.bin").write_bytes(os.urandom(24 * 1024 * 1024))
        (src / "sub").mkdir()
        (src / "sub" / "nested.txt").write_text("nested\n")

        p = cli(B, "servers", "send", "--to", "server-a", "--from", "agents/demo", "--dest", "received/demo", "--stop-after-bytes", "6000000", "--json", check=False)
        ok("interrupted send stops on purpose", p.returncode != 0, p.stderr.strip()[:160])
        parts = list((A / "received" / "demo").glob(".*part"))
        ok("partial data kept on the server", len(parts) == 1, str([x.name for x in parts]))
        p = cli(B, "servers", "send", "--to", "server-a", "--from", "agents/demo", "--dest", "received/demo", "--json")
        rep = json.loads(p.stdout)
        ok("send resumes after interruption", rep["report"]["resumed_bytes"] > 0, f"resumed {rep['report']['resumed_bytes']} bytes")
        same = all(sha(src / f) == sha(A / "received" / "demo" / f) for f in ["small.txt", "empty.txt", "big.bin", "sub/nested.txt"])
        ok("sent files match SHA-256 (small, empty, 24 MB, nested)", same and rep["report"]["files"] == 4, json.dumps(rep["report"]))

        # pull with interruption
        (A / "received" / "demo" / "small.txt").write_text("changed on server\n")
        p = cli(B, "servers", "pull", "--from", "server-a", "--path", "received/demo", "--dest", "pulled", "--stop-after-bytes", "5000000", "--json", check=False)
        ok("interrupted pull stops on purpose", p.returncode != 0)
        rep = json.loads(cli(B, "servers", "pull", "--from", "server-a", "--path", "received/demo", "--dest", "pulled", "--json").stdout)
        ok("pull resumes after interruption", rep["report"]["resumed_bytes"] > 0, f"resumed {rep['report']['resumed_bytes']} bytes")
        same = all(sha(A / "received" / "demo" / f) == sha(B / "pulled" / f) for f in ["small.txt", "empty.txt", "big.bin", "sub/nested.txt"])
        ok("pulled files match SHA-256", same)

        # damaged partial is detected: corrupt the partial and resume -> prefix check restarts it
        p = cli(B, "servers", "send", "--to", "server-a", "--from", "agents/demo/big.bin", "--dest", "received/second.bin", "--stop-after-bytes", "5000000", "--json", check=False)
        part = A / "received" / ".second.bin.osmlink-part"
        if part.exists():
            with open(part, "r+b") as f:
                f.seek(10)
                f.write(b"XXXX")
        cli(B, "servers", "send", "--to", "server-a", "--from", "agents/demo/big.bin", "--dest", "received/second.bin", "--json")
        ok("damaged partial data is replaced and final checksum matches", sha(A / "received" / "second.bin") == sha(src / "big.bin"))

        # checksum failure on finish
        key = json.loads((A / "servers" / "node.json").read_text())["link_key"]
        def req(path, data=None, auth=key, method=None):
            r = urllib.request.Request(f"http://127.0.0.1:{FEED}{path}", data=data, method=method)
            if data is not None:
                r.add_header("Content-Type", "application/json")
            if auth:
                r.add_header("Authorization", "Bearer " + auth)
            try:
                with urllib.request.urlopen(r, timeout=10) as resp:
                    return resp.status, resp.read()
            except urllib.error.HTTPError as e:
                return e.code, e.read()
        s, _ = req("/api/servers/link/info", auth=None)
        ok("link refuses requests without the key", s == 401, str(s))
        s, _ = req("/api/servers/link/info", auth="0" * 64)
        ok("link refuses a wrong key", s == 401, str(s))
        s, _ = req("/api/servers/link/list?path=../")
        ok("link refuses '..' paths", s == 400, str(s))
        s, _ = req("/api/servers/link/put?path=servers/node.json&sha256=" + "a" * 64 + "&offset=0&size=1", data=b"x", method="PUT")
        ok("link refuses writing the link key file", s == 400, str(s))
        good = hashlib.sha256(b"hello").hexdigest()
        req("/api/servers/link/put?path=received/bad.txt&sha256=" + good + "&offset=0&size=5", data=b"hellO", method="PUT")
        s, body = req("/api/servers/link/finish", data=json.dumps({"path": "received/bad.txt", "sha256": good, "size": 5}).encode(), method="POST")
        ok("finish rejects a checksum mismatch", s == 400 and not (A / "received" / "bad.txt").exists(), body.decode()[:120])

        # sync
        (B / "syncme").mkdir()
        (A / "syncsrv").mkdir()
        (B / "syncme" / "local.txt").write_text("l1")
        (A / "syncsrv" / "remote.txt").write_text("r1")
        (B / "syncme" / "both.txt").write_text("same")
        (A / "syncsrv" / "both.txt").write_text("same")
        cli(B, "servers", "sync", "--with", "server-a", "--local", "syncme", "--remote", "syncsrv", "--mode", "two-way", "--json")
        ok("two-way sync copies both directions", (A / "syncsrv" / "local.txt").exists() and (B / "syncme" / "remote.txt").exists())
        (B / "syncme" / "both.txt").write_text("local change")
        (A / "syncsrv" / "both.txt").write_text("remote change")
        rep = json.loads(cli(B, "servers", "sync", "--with", "server-a", "--local", "syncme", "--remote", "syncsrv", "--mode", "two-way", "--json").stdout)
        conf_b = list((B / "syncme").glob("both.conflict-*"))
        conf_a = list((A / "syncsrv").glob("both.conflict-*"))
        ok("two-way conflict keeps both copies on both sides", len(conf_b) == 1 and len(conf_a) == 1
           and conf_b[0].read_text() == "local change" and (B / "syncme" / "both.txt").read_text() == "remote change"
           and (A / "syncsrv" / "both.txt").read_text() == "remote change", json.dumps(rep["changes"]))
        (B / "syncme" / "push.txt").write_text("p")
        cli(B, "servers", "sync", "--with", "server-a", "--local", "syncme", "--remote", "syncsrv", "--mode", "push", "--json")
        ok("one-way push sync", (A / "syncsrv" / "push.txt").read_text() == "p")
        (A / "syncsrv" / "pull.txt").write_text("q")
        cli(B, "servers", "sync", "--with", "server-a", "--local", "syncme", "--remote", "syncsrv", "--mode", "pull", "--json")
        ok("one-way pull sync", (B / "syncme" / "pull.txt").read_text() == "q")

        # backup
        (A / "agents" / "a1").mkdir(parents=True)
        (A / "agents" / "a1" / "memory.json").write_text('{"m":1}')
        rep = json.loads(cli(B, "servers", "backup", "--from", "server-a", "--json").stdout)
        saved = list((B / "server-backups" / "server-a").glob("*/agents/a1/memory.json"))
        ok("backup copies server agent data to the PC", len(saved) == 1 and saved[0].read_text() == '{"m":1}', rep.get("saved_to", ""))

        # control default off
        p = cli(B, "servers", "control", "--on", "server-a", "status", "--json", check=False)
        ok("remote status works over the link", p.returncode == 0, p.stdout[:120])
        p = cli(B, "servers", "control", "--on", "server-a", "restart", "--json", check=False)
        ok("remote restart refused unless allowed", p.returncode != 0, p.stderr.strip()[:120])

        # guides
        gh = W / "guide-home"
        ws = W / "guide-ws"
        gh.mkdir()
        ws.mkdir()
        (gh / ".codex").mkdir()
        (gh / "AGENTS.md").write_text("my own notes\n")
        cli(A, "servers", "guides", "--yes", "--workspace", str(ws), "--json", env={"HOME": str(gh)})
        files = [gh / "AGENTS.md", gh / "CLAUDE.md", gh / ".codex" / "AGENTS.md", ws / "AGENTS.md", ws / "CLAUDE.md", A / "README-OSMINIAI.txt"]
        missing = [str(f) for f in files if not f.exists() or "Use OSminiAI first" not in f.read_text()]
        ok("guides written where AI tools read them", not missing, str(missing))
        ok("existing user text in AGENTS.md kept", (gh / "AGENTS.md").read_text().startswith("my own notes"))
        ok("MCP config added for a present CLI (codex)", "osminiai" in (gh / ".codex" / "config.toml").read_text())
        ok("no MCP config created for absent CLIs", not (gh / ".claude.json").exists())
        g = cli(A, "guide").stdout
        ok("osminiai guide prints the agent guide", "OSminiAI agent guide" in g and "servers send" in g and "install.sh" in g and "page-map" in g)
        ok("servers options lists own computers first", cli(A, "servers", "options").stdout.index("spare PC") < cli(A, "servers", "options").stdout.index("Oracle"))
        ok("servers options does not list Altare", "altare" not in cli(A, "servers", "options").stdout.lower())
        pre = json.loads(cli(A, "servers", "preflight", "--json").stdout)
        ok("preflight reports memory, disk and arch", pre["memory_bytes"] and pre["arch"], f"{pre['memory']} RAM, {pre['disk_free']} free")
        plan = json.loads(cli(A, "servers", "setup", "--json").stdout)
        ok("setup dry run shows sleep advice and startup plan", plan["applied"] is False and plan["sleep"]["how_to_turn_off"], "; ".join(plan["steps"])[:200])
    finally:
        srv.terminate()
        srv.wait(10)
    finish(0 if all(r["pass"] for r in results) else 1)


if __name__ == "__main__":
    main()
