#!/usr/bin/env python3
"""Sign in to a local fake site with the kept profile, then check later headless jobs."""
import http.server, json, os, shutil, subprocess, sys, threading, time
from pathlib import Path

LOGIN = b'''<!doctype html><html><body><h1>Fake login</h1>
<script>fetch('/login',{method:'POST',headers:{'Content-Type':'application/x-www-form-urlencoded'},body:'user=demo'});</script>
</body></html>'''

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        return
    def do_GET(self):
        cookie = self.headers.get('Cookie') or ''
        signed = 'osmini_fake_login=yes' in cookie
        body = b'signed-in' if signed else b'signed-out'
        if self.path.startswith('/login'):
            body = LOGIN
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_POST(self):
        body = b'ok'
        self.send_response(200)
        self.send_header('Set-Cookie', 'osmini_fake_login=yes; Path=/')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

def run(binary, home, args, env, check=True):
    p = subprocess.run([binary, '--home', str(home), *args], env=env, text=True, capture_output=True, timeout=180)
    if check and p.returncode:
        raise RuntimeError((p.stdout + p.stderr)[-2000:])
    return p

def page_text(binary, home, env, url):
    p = run(binary, home, ['--session', 'demo', 'adapters', 'run', 'headless_browser_dump_dom', '--url', url], env)
    return p.stdout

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
    chrome = shutil.which('google-chrome') or shutil.which('google-chrome-stable') or shutil.which('chromium') or shutil.which('msedge')
    if not chrome:
        raise SystemExit('no headed Chrome/Chromium/Edge for the sign-in window')
    env['OSMINIAI_SIGNIN_BROWSER'] = chrome
    report = {}
    run(binary, home, ['host', 'keep-login', 'demo'], env)
    agent_env = dict(env, OSMINIAI_AGENT_COMMAND='1')
    denied = run(binary, home, ['host', 'sign-in', 'demo', '--url', base + '/login'], agent_env, check=False)
    report['agent_blocked'] = denied.returncode != 0
    proc = subprocess.Popen([binary, '--home', str(home), 'host', 'sign-in', 'demo', '--url', base + '/login'], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    time.sleep(8)
    subprocess.run(['pkill', '-f', 'browser-login-'], check=False)
    try:
        stdout, stderr = proc.communicate(timeout=30)
    except subprocess.TimeoutExpired:
        proc.kill()
        stdout, stderr = proc.communicate()
    report['signin_exit'] = proc.returncode
    report['signin_message_ok'] = 'kept profile' in (stdout + stderr)
    after = page_text(binary, home, env, base + '/')
    report['persisted'] = 'signed-in' in after and 'signed-out' not in after
    run(binary, home, ['host', 'forget-logins', 'demo'], env)
    cleared = page_text(binary, home, env, base + '/')
    report['forgotten'] = 'signed-out' in cleared
    report['pass'] = all(report[k] for k in ('agent_blocked', 'persisted', 'forgotten'))
    (out / 'signin-report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(report))
    server.shutdown()
    return 0 if report['pass'] else 1

if __name__ == '__main__':
    sys.exit(main())
