#!/usr/bin/env python3
"""Owner sign-in with a headed system browser, then read with bundled OSminiBrowser.

Usage: python3 scripts/test-keep-login-signin.py <osminiai> <out-dir>
Never prints cookies.
"""
import http.server
import json
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

LOGIN = b'''<!doctype html><html><body><h1>Fake login</h1>
<script>
fetch('/login-persistent', {method:'POST'});
fetch('/login-session', {method:'POST'});
</script></body></html>'''

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        return

    def do_GET(self):
        cookie = self.headers.get('Cookie') or ''
        persistent = 'persist=yes' in cookie
        session = 'session=yes' in cookie
        if self.path.startswith('/login'):
            body = LOGIN
        else:
            body = ('persistent=' + ('yes' if persistent else 'no') + ';session=' + ('yes' if session else 'no')).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        body = b'ok'
        self.send_response(200)
        if self.path.startswith('/login-persistent'):
            self.send_header('Set-Cookie', 'persist=yes; Path=/; Max-Age=86400')
        elif self.path.startswith('/login-session'):
            self.send_header('Set-Cookie', 'session=yes; Path=/')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def run(binary, home, args, env, check=True):
    p = subprocess.run([binary, '--home', str(home), *args], env=env, text=True, capture_output=True, timeout=180)
    if check and p.returncode:
        raise RuntimeError((p.stdout + p.stderr)[-1500:])
    return p


def browser_processes():
    """Command lines of browser processes running now. Does not read cookies."""
    found = []
    if os.name == 'nt':
        out = subprocess.run(
            ['powershell', '-NoProfile', '-Command',
             "Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'chrome|headless|msedge|chromium' } | ForEach-Object { $_.ExecutablePath }"],
            text=True, capture_output=True)
        found = [line.strip() for line in out.stdout.splitlines() if line.strip()]
    else:
        for entry in Path('/proc').iterdir():
            if not entry.name.isdigit():
                continue
            try:
                cmd = (entry / 'cmdline').read_bytes().split(b'\0')[0].decode('utf-8', 'replace')
            except OSError:
                continue
            name = Path(cmd).name.lower()
            if any(token in name for token in ('chrome', 'headless', 'chromium', 'msedge')):
                found.append(cmd)
    return sorted(set(found))


def page_text(binary, home, env, url, seen):
    proc = subprocess.Popen(
        [binary, '--home', str(home), '--session', 'demo', 'adapters', 'run', 'headless_browser_dump_dom', '--url', url],
        env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    while proc.poll() is None:
        seen.update(browser_processes())
        time.sleep(0.05)
    stdout, stderr = proc.communicate(timeout=30)
    if proc.returncode:
        raise RuntimeError((stdout + stderr)[-1500:])
    return stdout


def child_pids(pid):
    if os.name == 'nt':
        out = subprocess.run(
            ['powershell', '-NoProfile', '-Command',
             f'Get-CimInstance Win32_Process -Filter "ParentProcessId={pid}" | ForEach-Object {{ $_.ProcessId }}'],
            text=True, capture_output=True)
        return [int(x) for x in out.stdout.split() if x.isdigit()]
    out = subprocess.run(['ps', '-o', 'pid=', '--ppid', str(pid)], text=True, capture_output=True)
    return [int(x) for x in out.stdout.split() if x.isdigit()]

def descendant_pids(pid):
    found = []
    stack = [pid]
    seen = {pid}
    while stack:
        current = stack.pop()
        for kid in child_pids(current):
            if kid not in seen:
                seen.add(kid)
                found.append(kid)
                stack.append(kid)
    return found

def profile_browser_pids(home):
    """Browsers using this test's kept profile, including a de-elevated relaunch."""
    marker = str(Path(home).resolve())
    found = []
    if os.name == 'nt':
        out = subprocess.run(
            ['powershell', '-NoProfile', '-Command',
             "Get-CimInstance Win32_Process | Where-Object { $_.CommandLine } | ForEach-Object { '{0}|{1}' -f $_.ProcessId, $_.CommandLine }"],
            text=True, capture_output=True)
        for line in out.stdout.splitlines():
            if '|' not in line:
                continue
            pid, cmd = line.split('|', 1)
            if pid.isdigit() and marker.lower() in cmd.lower() and 'browser-login-' in cmd.lower():
                found.append(int(pid))
    else:
        for entry in Path('/proc').iterdir():
            if not entry.name.isdigit():
                continue
            try:
                cmd = (entry / 'cmdline').read_bytes().replace(b'\0', b' ').decode('utf-8', 'replace')
            except OSError:
                continue
            if marker in cmd and 'browser-login-' in cmd:
                found.append(int(entry.name))
    return found

def close_own(proc, home):
    targets = descendant_pids(proc.pid) + profile_browser_pids(home)
    kids = []
    for kid in targets:
        if kid not in kids and kid != proc.pid:
            kids.append(kid)
    for kid in kids:
        if os.name == 'nt':
            subprocess.run(['taskkill', '/PID', str(kid)], check=False)
        else:
            os.kill(kid, signal.SIGTERM)
    try:
        proc.wait(timeout=20)
    except subprocess.TimeoutExpired:
        proc.terminate()
        proc.wait(timeout=10)


def main():
    binary = str(Path(sys.argv[1]).resolve())
    out = Path(sys.argv[2]).resolve()
    out.mkdir(parents=True, exist_ok=True)
    home = out / 'home'
    home.mkdir(exist_ok=True)
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = 'http://127.0.0.1:%d' % server.server_port
    env = dict(os.environ)
    report = {'bundled_browser': env.get('OSMINIBROWSER_RUNTIME_DIR', '')}
    chrome = shutil.which('google-chrome') or shutil.which('google-chrome-stable') or shutil.which('chromium')
    if os.name == 'nt':
        for candidate in [
            os.path.expandvars(r'%PROGRAMFILES%\Google\Chrome\Application\chrome.exe'),
            os.path.expandvars(r'%PROGRAMFILES(X86)%\Microsoft\Edge\Application\msedge.exe'),
            os.path.expandvars(r'%PROGRAMFILES%\Microsoft\Edge\Application\msedge.exe'),
        ]:
            if Path(candidate).is_file():
                chrome = candidate
                break
    if not chrome:
        raise SystemExit('no headed system browser')
    report['signin_browser'] = Path(chrome).name
    run(binary, home, ['host', 'keep-login', 'demo'], env)

    agent_env = dict(env, OSMINIAI_AGENT_COMMAND='1')
    denied = run(binary, home, ['host', 'sign-in', 'demo', '--url', base + '/login'], agent_env, check=False)
    denied_text = denied.stdout + denied.stderr
    report['agent_exit'] = denied.returncode
    report['agent_blocked'] = denied.returncode != 0 and ('owner' in denied_text.lower() or 'agent' in denied_text.lower() or 'refused' in denied_text.lower())
    report['agent_message'] = denied_text.strip()[:300]

    proc = subprocess.Popen(
        [binary, '--home', str(home), 'host', 'sign-in', 'demo', '--url', base + '/login'],
        env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    time.sleep(10)
    close_own(proc, home)
    stdout, stderr = proc.communicate(timeout=20)
    report['signin_exit'] = proc.returncode
    report['signin_closed'] = 'kept profile' in (stdout + stderr)

    seen = set()
    after = page_text(binary, home, env, base + '/', seen)
    report['persistent_cookie_survived'] = 'persistent=yes' in after
    report['session_cookie_survived'] = 'session=yes' in after
    run(binary, home, ['host', 'forget-logins', 'demo'], env)
    cleared = page_text(binary, home, env, base + '/', seen)
    bundled = Path(binary).resolve().parent / 'osminibrowser'
    report['later_read_browsers'] = sorted(seen)
    report['bundled_browser_beside_binary'] = str(bundled) if bundled.is_dir() else ''
    report['later_read_used_bundled'] = any('osminibrowser' in item.replace('\\', '/').lower() for item in seen)
    report['forgotten'] = 'persistent=no' in cleared and 'session=no' in cleared
    report['pass'] = bool(report['agent_blocked'] and report['persistent_cookie_survived'] and report['forgotten'])
    (out / 'signin-report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report, indent=2))
    server.shutdown()
    return 0 if report['pass'] else 1

if __name__ == '__main__':
    sys.exit(main())
