#!/usr/bin/env python3
"""Batch 2 real end-to-end evidence runner."""
import hashlib, http.server, json, os, shutil, subprocess, sys, tarfile, threading, time, urllib.request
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
        'pdf_exit': p_pdf.returncode,
        'pdf_bytes': pdf_file.stat().st_size if pdf_file.exists() else 0,
        'pdf_header': pdf_head,
    }

    # #22: Completed Send from Windows app via local dashboard API (/api/share/send)
    port = 17777
    ui = subprocess.Popen([exe, '--home', str(home), '--no-update-check', '--no-mini', 'ui', '--bind', f'127.0.0.1:{port}', '--no-open'], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        uibase = f'http://127.0.0.1:{port}'
        wait_health(uibase)
        _, sent_team = req(uibase + '/api/share/send', {
            'source': {'kind': 'workspace', 'session': 'default', 'paths': ['notes.txt']},
            'target': {'kind': 'team'},
            'confirm': True,
            'request_id': 'win-send-team-1',
        })
        report['win_send_api'] = {'sent_team': sent_team}
    except Exception as e:
        report['win_send_api'] = {'error': str(e)}
    finally:
        ui.terminate()
        try: ui.wait(timeout=10)
        except Exception: ui.kill()

    # #32: Windows shortcuts (verify real .lnk files on disk) + Notepad + desktop_windows + desktop_screenshot
    lnk_desktop = Path(os.path.expandvars(r'%USERPROFILE%\Desktop\OSminiAI.lnk'))
    lnk_start = Path(os.path.expandvars(r'%APPDATA%\Microsoft\Windows\Start Menu\Programs\OSminiAI.lnk'))
    lnk_auto = Path(os.path.expandvars(r'%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup\OSminiAI.lnk'))
    p_setup = subprocess.run([exe, '--home', str(home), '--no-update-check', 'setup', '--shortcut', '--autostart', '--json'], env=env, text=True, capture_output=True, timeout=60)
    lnk_after_install = {'desktop': lnk_desktop.is_file(), 'start_menu': lnk_start.is_file(), 'autostart': lnk_auto.is_file()}
    p_unsetup = subprocess.run([exe, '--home', str(home), '--no-update-check', 'setup', '--uninstall', '--yes', '--json'], env=env, text=True, capture_output=True, timeout=60)
    lnk_after_uninstall = {'desktop': lnk_desktop.exists(), 'start_menu': lnk_start.exists(), 'autostart': lnk_auto.exists()}

    notepad = subprocess.Popen(['notepad.exe'])
    time.sleep(1.5)
    p_dc_on = subprocess.run([exe, '--home', str(home), '--no-update-check', 'host', 'desktop', 'screenshot'], env=env, text=True, capture_output=True, timeout=30)
    mcp_proc = subprocess.Popen([exe, '--home', str(home), '--no-update-check', '--no-mini', 'mcp'], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    dc_win_resp = ''
    try:
        init_msg = json.dumps({'jsonrpc':'2.0','id':1,'method':'initialize','params':{'protocolVersion':'2024-11-05','capabilities':{},'clientInfo':{'name':'qa','version':'1'}}}) + '\n'
        call_win = json.dumps({'jsonrpc':'2.0','id':2,'method':'tools/call','params':{'name':'desktop_windows','arguments':{}}}) + '\n'
        call_shot = json.dumps({'jsonrpc':'2.0','id':3,'method':'tools/call','params':{'name':'desktop_screenshot','arguments':{}}}) + '\n'
        mcp_out, _ = mcp_proc.communicate(init_msg + call_win + call_shot, timeout=25)
        dc_win_resp = mcp_out[-2000:]
    except Exception as e:
        dc_win_resp = str(e)
        mcp_proc.kill()
    finally:
        notepad.terminate()
    p_dc_off = subprocess.run([exe, '--home', str(home), '--no-update-check', 'host', 'desktop', 'off'], env=env, text=True, capture_output=True, timeout=30)
    desktop_exe = Path(exe).parent / 'osminiai-desktop.exe'
    report['win_desktop'] = {
        'setup_exit': p_setup.returncode,
        'lnk_after_install': lnk_after_install,
        'unsetup_exit': p_unsetup.returncode,
        'lnk_after_uninstall': lnk_after_uninstall,
        'desktop_on_exit': p_dc_on.returncode,
        'desktop_mcp_responses': dc_win_resp,
        'desktop_off_exit': p_dc_off.returncode,
        'desktop_exe_exists': desktop_exe.is_file(),
    }
    (out / 'windows-report.json').write_text(json.dumps(report, indent=2), encoding='utf-8')
    print(json.dumps(report, indent=2))
    ok = (
        report['win_browser']['clicked_typed_uploaded']
        and report['win_browser']['pdf_header'].startswith('%PDF-')
        and 'error' not in report['win_send_api']
        and all(lnk_after_install.values())
        and not any(lnk_after_uninstall.values())
        and report['win_desktop']['desktop_on_exit'] == 0
    )
    sys.exit(0 if ok else 1)

def run_linux_e2e(exe, out_dir):
    out = Path(out_dir); out.mkdir(parents=True, exist_ok=True)
    exe_path = Path(exe).resolve()
    report = {'exe': str(exe_path)}

    # #30: Real Linux shortcuts & autostart + uninstall
    fake_home = out / 'fake_home'
    (fake_home / 'Desktop').mkdir(parents=True, exist_ok=True)
    os_home = out / 'setup_home'; os_home.mkdir(exist_ok=True)
    env_s = dict(os.environ, HOME=str(fake_home))
    env_s.pop('XDG_DATA_HOME', None); env_s.pop('XDG_CONFIG_HOME', None)
    p1 = subprocess.run([str(exe_path), '--home', str(os_home), '--no-update-check', 'setup', '--shortcut', '--autostart', '--json'], env=env_s, text=True, capture_output=True, timeout=30)
    f_app = fake_home / '.local' / 'share' / 'applications' / 'osminiai.desktop'
    f_desk = fake_home / 'Desktop' / 'osminiai.desktop'
    f_auto = fake_home / '.config' / 'autostart' / 'osminiai.desktop'
    created = {'app': f_app.is_file(), 'desktop': f_desk.is_file(), 'autostart': f_auto.is_file()}
    p2 = subprocess.run([str(exe_path), '--home', str(os_home), '--no-update-check', 'setup', '--uninstall', '--yes', '--json'], env=env_s, text=True, capture_output=True, timeout=30)
    after_un = {'app': f_app.exists(), 'desktop': f_desk.exists(), 'autostart': f_auto.exists()}
    report['linux_shortcuts'] = {'install_exit': p1.returncode, 'created': created, 'uninstall_exit': p2.returncode, 'after_uninstall': after_un}

    # #16: Real Linux portable Node & Ollama installs (checksum-verified, no sudo, no GitHub token)
    tools_home = out / 'tools_home'; tools_home.mkdir(exist_ok=True)
    env_tools = {k: v for k, v in os.environ.items() if k not in ('GITHUB_TOKEN', 'GH_TOKEN')}
    p_node = subprocess.run([str(exe_path), '--home', str(tools_home), '--no-update-check', 'tools', 'install', 'node'], env=env_tools, text=True, capture_output=True, timeout=180)
    node_bin = next((p for p in (tools_home / 'tools' / 'node').rglob('node') if p.is_file() and os.access(p, os.X_OK)), None) if (tools_home / 'tools' / 'node').exists() else None
    node_ver = subprocess.check_output([str(node_bin), '--version'], text=True).strip() if node_bin else ''
    p_oll = subprocess.run([str(exe_path), '--home', str(tools_home), '--no-update-check', 'tools', 'install', 'ollama'], env=env_tools, text=True, capture_output=True, timeout=480)
    oll_bin = next((p for p in (tools_home / 'tools' / 'ollama').rglob('ollama') if p.is_file() and os.access(p, os.X_OK)), None) if (tools_home / 'tools' / 'ollama').exists() else None
    oll_ver = subprocess.check_output([str(oll_bin), '--version'], text=True, stderr=subprocess.STDOUT).strip() if oll_bin else ''
    report['linux_installers'] = {
        'node_exit': p_node.returncode, 'node_version': node_ver, 'node_err': p_node.stderr[-800:],
        'ollama_exit': p_oll.returncode, 'ollama_version': oll_ver, 'ollama_err': p_oll.stderr[-800:],
    }

    # #19: Real manual `osminiai update --yes` -> `update --rollback` on managed layout with fixed binary
    mroot = out / 'managed'
    v_old = mroot / 'versions' / '1.9.18'
    v_old.mkdir(parents=True, exist_ok=True)
    shutil.copy2(exe_path, v_old / 'osminiai')
    (v_old / '.osminiai-version').write_text('1.9.18\n')
    cur = mroot / 'current'
    cur.symlink_to(v_old)
    feed = out / 'feed'; feed.mkdir(exist_ok=True)
    stage = out / 'stage' / 'osminiai-v1.9.99-linux-x86_64'; stage.mkdir(parents=True, exist_ok=True)
    shutil.copy2(exe_path, stage / 'osminiai')
    arch_name = 'osminiai-v1.9.99-linux-x86_64.tar.gz'
    arch_path = feed / arch_name
    with tarfile.open(arch_path, 'w:gz') as tf:
        tf.add(stage, arcname='osminiai-v1.9.99-linux-x86_64')
    sha = hashlib.sha256(arch_path.read_bytes()).hexdigest()
    (feed / 'SHA256SUMS.txt').write_text(f'{sha}  {arch_name}\n')
    class FeedH(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *a, **k): super().__init__(*a, directory=str(feed), **k)
        def do_GET(self):
            if self.path.endswith('/latest'):
                base_url = f'http://127.0.0.1:{self.server.server_port}'
                body = json.dumps({'tag_name': 'v1.9.99', 'assets': [
                    {'name': arch_name, 'browser_download_url': f'{base_url}/{arch_name}'},
                    {'name': 'SHA256SUMS.txt', 'browser_download_url': f'{base_url}/SHA256SUMS.txt'},
                ]}).encode()
                self.send_response(200); self.send_header('Content-Type','application/json'); self.send_header('Content-Length', str(len(body))); self.end_headers(); self.wfile.write(body)
                return
            super().do_GET()
        def log_message(self, *a): pass
    fsrv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), FeedH)
    threading.Thread(target=fsrv.serve_forever, daemon=True).start()
    fenv = dict(os.environ, OSMINIAI_UPDATE_API=f'http://127.0.0.1:{fsrv.server_port}/latest')
    p_upd = subprocess.run([str(cur / 'osminiai'), 'update', '--yes'], env=fenv, text=True, capture_output=True, timeout=60)
    after_upd_target = str(cur.resolve())
    p_rb = subprocess.run([str(cur / 'osminiai'), 'update', '--rollback'], env=fenv, text=True, capture_output=True, timeout=60)
    after_rb_target = str(cur.resolve())
    report['manual_update_rollback'] = {
        'update_exit': p_upd.returncode, 'update_out': (p_upd.stdout + p_upd.stderr)[-400:],
        'after_update_target': after_upd_target,
        'rollback_exit': p_rb.returncode, 'rollback_out': (p_rb.stdout + p_rb.stderr)[-400:],
        'after_rollback_target': after_rb_target,
        'switched_to_new': after_upd_target.endswith('1.9.99'),
        'rolled_back_to_old': after_rb_target.endswith('1.9.18'),
    }

    # #33: Real active UFW check via `osminiai doctor --json` (wifi_firewall::check(7429))
    ufw_home = out / 'ufw_home'; ufw_home.mkdir(exist_ok=True)
    def probe_doctor(use_sudo=False):
        cmd = (['sudo'] if use_sudo else []) + [str(exe_path), '--home', str(ufw_home), '--no-update-check', 'doctor', '--json']
        proc = subprocess.run(cmd, text=True, capture_output=True, timeout=30)
        warning = None
        parse_err = None
        try:
            warning = json.loads(proc.stdout).get('wifi_firewall_warning')
        except Exception as exc:
            parse_err = f'{exc}: {(proc.stdout + proc.stderr)[-300:]}'
        return proc.returncode, warning, parse_err

    ufw_report = {}
    try:
        p_ufw_en = subprocess.run(['sudo', 'ufw', '--force', 'enable'], text=True, capture_output=True, timeout=30)
        ufw_report['enable_exit'] = p_ufw_en.returncode
        ufw_report['enable_out'] = (p_ufw_en.stdout + p_ufw_en.stderr).strip()[-300:]

        rc_nr, warn_nr, err_nr = probe_doctor(use_sudo=False)
        rc_r, warn_r, err_r = probe_doctor(use_sudo=True)
        ufw_report['blocked_nonroot'] = {'exit': rc_nr, 'warning': warn_nr, 'error': err_nr}
        ufw_report['blocked_root'] = {'exit': rc_r, 'warning': warn_r, 'error': err_r}

        p_ufw_allow = subprocess.run(['sudo', 'ufw', 'allow', '7429/tcp'], text=True, capture_output=True, timeout=30)
        ufw_report['allow_exit'] = p_ufw_allow.returncode
        ufw_report['allow_out'] = (p_ufw_allow.stdout + p_ufw_allow.stderr).strip()[-300:]

        rc_al, warn_al, err_al = probe_doctor(use_sudo=True)
        ufw_report['allowed_root'] = {'exit': rc_al, 'warning': warn_al, 'error': err_al}
    finally:
        subprocess.run(['sudo', 'ufw', '--force', 'delete', 'allow', '7429/tcp'], text=True, capture_output=True, timeout=30)
        p_ufw_dis = subprocess.run(['sudo', 'ufw', '--force', 'disable'], text=True, capture_output=True, timeout=30)
        ufw_report['disable_exit'] = p_ufw_dis.returncode
        ufw_report['disable_out'] = (p_ufw_dis.stdout + p_ufw_dis.stderr).strip()[-300:]

    rc_dis, warn_dis, err_dis = probe_doctor(use_sudo=False)
    ufw_report['disabled_nonroot'] = {'exit': rc_dis, 'warning': warn_dis, 'error': err_dis}
    ufw_report['detected_blocked'] = (
        ufw_report.get('enable_exit') == 0
        and isinstance(ufw_report.get('blocked_nonroot', {}).get('warning'), str)
        and '7429' in ufw_report['blocked_nonroot']['warning']
        and 'UFW' in ufw_report['blocked_nonroot']['warning']
        and isinstance(ufw_report.get('blocked_root', {}).get('warning'), str)
        and '7429' in ufw_report['blocked_root']['warning']
        and 'UFW' in ufw_report['blocked_root']['warning']
    )
    ufw_report['cleared_after_allow'] = (
        ufw_report.get('allow_exit') == 0
        and ufw_report.get('allowed_root', {}).get('exit') == 0
        and ufw_report.get('allowed_root', {}).get('error') is None
        and ufw_report.get('allowed_root', {}).get('warning') is None
    )
    ufw_report['cleared_after_disable'] = (
        ufw_report.get('disable_exit') == 0
        and rc_dis == 0
        and err_dis is None
        and warn_dis is None
    )
    report['linux_ufw'] = ufw_report

    (out / 'linux-e2e-report.json').write_text(json.dumps(report, indent=2))
    print(json.dumps(report, indent=2))
    ok = (
        all(created.values()) and not any(after_un.values())
        and p_node.returncode == 0 and node_ver.startswith('v')
        and p_oll.returncode == 0 and bool(oll_ver)
        and report['manual_update_rollback']['switched_to_new']
        and report['manual_update_rollback']['rolled_back_to_old']
        and ufw_report['detected_blocked']
        and ufw_report['cleared_after_allow']
        and ufw_report['cleared_after_disable']
    )
    sys.exit(0 if ok else 1)

if __name__ == '__main__':
    mode = sys.argv[1]
    if mode == 'windows':
        run_windows_checks(sys.argv[2], sys.argv[3])
    elif mode == 'linux-e2e':
        run_linux_e2e(sys.argv[2], sys.argv[3])
    else:
        raise SystemExit('unknown mode')
