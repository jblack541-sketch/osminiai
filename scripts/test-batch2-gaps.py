#!/usr/bin/env python3
"""Batch 2 cross-platform evidence runner: #7 Win browser, #10 Linux CPU Ollama, #22 Win Send, #32 Win shortcuts/desktop."""
import http.server, json, os, shutil, subprocess, sys, threading, time, urllib.request
from pathlib import Path

def req(url, body=None, timeout=120):
    data = json.dumps(body).encode() if body is not None else None
    headers = {'Content-Type': 'application/json'} if data is not None else {}
    r = urllib.request.Request(url, data=data, headers=headers, method='POST' if data is not None else 'GET')
    with urllib.request.urlopen(r, timeout=timeout) as resp:
        return resp.status, json.loads(resp.read().decode())

def wait_health(base, timeout=30):
    end = time.time() + timeout
    while time.time() < end:
        try:
            with urllib.request.urlopen(base + '/health', timeout=2) as resp:
                if resp.status == 200:
                    return True
        except Exception:
            time.sleep(0.3)
    raise RuntimeError('ui server did not become healthy')

def run_windows_checks(exe, out_dir):
    out = Path(out_dir); out.mkdir(parents=True, exist_ok=True)
    home = out / 'home'; home.mkdir(exist_ok=True)
    site = out / 'site'; site.mkdir(exist_ok=True)
    (site / 'index.html').write_text('''<!doctype html><html><head><meta charset='utf-8'><title>win gap</title></head><body>
<h1>Windows gap check</h1><input id='name'><input id='file' type='file'><button id='go'>Apply</button><p id='out'>idle</p>
<script>document.getElementById('go').onclick=function(){var f=document.getElementById('file').files[0];
document.getElementById('out').textContent='clicked name='+document.getElementById('name').value+' file='+(f?f.name:'none');};</script>
</body></html>''', encoding='utf-8')
    ws = home / 'sessions' / 'default' / 'workspace'; ws.mkdir(parents=True, exist_ok=True)
    (ws / 'upload.txt').write_text('win-upload-ok\n', encoding='utf-8')
    (ws / 'notes.txt').write_text('Hello from Windows Send test\n', encoding='utf-8')

    class H(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *a, **k): super().__init__(*a, directory=str(site), **k)
        def log_message(self, *a): pass
    srv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    base = f'http://127.0.0.1:{srv.server_port}'
    env = dict(os.environ); env.pop('OSMINIAI_BROWSER', None); env['OSMINIAI_HOME'] = str(home)
    report = {'exe': exe, 'version': subprocess.check_output([exe, '--version'], text=True).strip()}

    # #7: Windows bundled browser clicks, typing, upload, PDF
    steps = [
        {'action': 'navigate', 'url': base + '/index.html'},
        {'action': 'type', 'selector': '#name', 'text': 'Kiln'},
        {'action': 'upload', 'selector': '#file', 'path': 'upload.txt'},
        {'action': 'click', 'selector': '#go'},
        {'action': 'dump_dom', 'output': 'after.html'},
    ]
    p_int = subprocess.run([exe, '--home', str(home), '--no-update-check', 'adapters', 'run', 'headless_browser_interact', '--steps', json.dumps(steps)], env=env, text=True, capture_output=True, timeout=120)
    after_file = ws / 'after.html'
    after_text = after_file.read_text(encoding='utf-8', errors='replace') if after_file.exists() else ''
    p_pdf = subprocess.run([exe, '--home', str(home), '--no-update-check', 'adapters', 'run', 'headless_browser_pdf', '--url', base + '/index.html', '--output', 'page.pdf'], env=env, text=True, capture_output=True, timeout=120)
    pdf_file = ws / 'page.pdf'
    pdf_head = pdf_file.read_bytes()[:8].decode('latin1') if pdf_file.exists() else ''
    report['win_browser'] = {
        'interact_exit': p_int.returncode,
        'interact_binary': json.loads(p_int.stdout).get('binary') if p_int.returncode == 0 and p_int.stdout.strip().startswith('{') else '',
        'clicked_typed_uploaded': 'clicked name=Kiln file=upload.txt' in after_text,
        'interact_err': p_int.stderr[-400:],
        'pdf_exit': p_pdf.returncode,
        'pdf_bytes': pdf_file.stat().st_size if pdf_file.exists() else 0,
        'pdf_header': pdf_head,
        'pdf_err': p_pdf.stderr[-400:],
    }

    # #22: Completed Send from Windows app
    port = 17777
    ui = subprocess.Popen([exe, '--home', str(home), '--no-update-check', '--no-mini', 'ui', '--bind', f'127.0.0.1:{port}', '--no-open'], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        uibase = f'http://127.0.0.1:{port}'
        wait_health(uibase)
        _, targets = req(uibase + '/api/share/targets')
        _, sent_team = req(uibase + '/api/share/send', {
            'source': {'kind': 'workspace', 'session': 'default', 'paths': ['notes.txt']},
            'target': {'kind': 'team'},
            'confirm': True,
            'request_id': 'win-send-team-1',
        })
        report['win_send'] = {'targets': targets, 'sent_team': sent_team}
    except Exception as e:
        report['win_send'] = {'error': str(e)}
    finally:
        ui.terminate()
        try: ui.wait(timeout=10)
        except Exception: ui.kill()

    # #32: Windows shortcuts, desktop control, desktop binary check
    p_setup = subprocess.run([exe, '--home', str(home), '--no-update-check', 'setup', '--shortcut', '--autostart', '--json'], env=env, text=True, capture_output=True, timeout=60)
    p_unsetup = subprocess.run([exe, '--home', str(home), '--no-update-check', 'setup', '--uninstall', '--yes', '--json'], env=env, text=True, capture_output=True, timeout=60)
    p_dc_on = subprocess.run([exe, '--home', str(home), '--no-update-check', 'host', 'desktop', 'screenshot'], env=env, text=True, capture_output=True, timeout=30)
    mcp_proc = subprocess.Popen([exe, '--home', str(home), '--no-update-check', '--no-mini', 'mcp'], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    dc_win_resp = ''
    try:
        init_msg = json.dumps({'jsonrpc':'2.0','id':1,'method':'initialize','params':{'protocolVersion':'2024-11-05','capabilities':{},'clientInfo':{'name':'qa','version':'1'}}}) + '\n'
        call_msg = json.dumps({'jsonrpc':'2.0','id':2,'method':'tools/call','params':{'name':'desktop_windows','arguments':{}}}) + '\n'
        mcp_out, _ = mcp_proc.communicate(init_msg + call_msg, timeout=20)
        dc_win_resp = mcp_out[-1500:]
    except Exception as e:
        dc_win_resp = str(e)
        mcp_proc.kill()
    p_dc_off = subprocess.run([exe, '--home', str(home), '--no-update-check', 'host', 'desktop', 'off'], env=env, text=True, capture_output=True, timeout=30)
    desktop_exe = Path(exe).parent / 'osminiai-desktop.exe'
    report['win_desktop'] = {
        'setup_exit': p_setup.returncode,
        'setup_stdout': p_setup.stdout[-1200:],
        'unsetup_exit': p_unsetup.returncode,
        'desktop_on_exit': p_dc_on.returncode,
        'desktop_windows_mcp': dc_win_resp,
        'desktop_off_exit': p_dc_off.returncode,
        'desktop_exe_exists': desktop_exe.is_file(),
    }
    (out / 'windows-report.json').write_text(json.dumps(report, indent=2), encoding='utf-8')
    print(json.dumps(report, indent=2))
    ok = (
        report['win_browser']['clicked_typed_uploaded']
        and report['win_browser']['pdf_header'].startswith('%PDF-')
        and 'error' not in report['win_send']
        and report['win_desktop']['setup_exit'] == 0
        and report['win_desktop']['desktop_on_exit'] == 0
    )
    sys.exit(0 if ok else 1)

def run_linux_ollama(exe, out_dir, model='smollm2:135m'):
    out = Path(out_dir); out.mkdir(parents=True, exist_ok=True)
    home = out / 'home'; home.mkdir(exist_ok=True)
    env = dict(os.environ); env['OSMINIAI_HOME'] = str(home)
    port = 17778
    ui = subprocess.Popen([exe, '--home', str(home), '--no-update-check', '--no-mini', 'ui', '--bind', f'127.0.0.1:{port}', '--no-open'], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    report = {'model': model}
    try:
        uibase = f'http://127.0.0.1:{port}'
        wait_health(uibase)
        _, agents = req(uibase + '/api/agents')
        # create local Ollama agent
        _, created = req(uibase + '/api/agents', {
            'id': 'cpu-ollama-qa',
            'name': 'CPU Ollama QA',
            'instructions': 'Answer in one short sentence.',
            'base_url': 'http://127.0.0.1:11434/v1',
            'model': model,
            'tool_mode': 'off',
        })
        t0 = time.time()
        _, reply = req(uibase + f"/api/agents/{created['id']}/chat", {'message': 'Say hello in five words.'}, timeout=180)
        elapsed = round(time.time() - t0, 2)
        report['elapsed_s'] = elapsed
        report['created'] = created
        report['reply'] = reply
        reply_text = json.dumps(reply)
        report['pass'] = len(reply_text) > 10 and 'error' not in reply
    except Exception as e:
        report['error'] = str(e)
        report['pass'] = False
    finally:
        ui.terminate()
        try: ui.wait(timeout=10)
        except Exception: ui.kill()
    (out / 'linux-ollama-report.json').write_text(json.dumps(report, indent=2), encoding='utf-8')
    print(json.dumps(report, indent=2))
    sys.exit(0 if report.get('pass') else 1)

if __name__ == '__main__':
    mode = sys.argv[1]
    if mode == 'windows':
        run_windows_checks(sys.argv[2], sys.argv[3])
    elif mode == 'linux-ollama':
        run_linux_ollama(sys.argv[2], sys.argv[3], sys.argv[4] if len(sys.argv) > 4 else 'smollm2:135m')
    else:
        raise SystemExit('unknown mode')
