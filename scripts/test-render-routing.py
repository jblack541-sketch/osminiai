#!/usr/bin/env python3
"""Run with a built osminiai binary and an optional test workspace directory."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def prepare_scene(scene):
    binary = shutil.which("blender")
    if binary:
        print("Using real Blender:", binary, flush=True)
        setup = f"""import bpy
s = bpy.context.scene
s.render.engine = 'CYCLES'
s.cycles.samples = 1
s.cycles.use_denoising = False
s.render.resolution_x = s.render.resolution_y = 16
s.render.resolution_percentage = 100
s.render.image_settings.file_format = 'PNG'
bpy.ops.wm.save_as_mainfile(filepath={str(scene)!r})
"""
        subprocess.run([binary, "-b", "--factory-startup", "--python-exit-code", "1",
                        "--python-expr", setup], check=True, timeout=120)
        return binary
    if os.name != "posix":
        sys.exit("No Blender or executable stand-in available on this platform")
    print("Blender not on PATH; using a Python stand-in for Blender", flush=True)
    fake = scene.parent / "stand-in"
    scene.write_bytes(b"tiny scene")
    fake.write_text('''#!/usr/bin/env python3
import base64, pathlib, sys
assert sys.argv[1] == '-b' and pathlib.Path(sys.argv[2]).read_bytes() == b'tiny scene'
assert sys.argv[-2:] == ['-f', '1']
out = pathlib.Path(sys.argv[sys.argv.index('-o') + 1] + '0001.png')
out.write_bytes(base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='))
''')
    fake.chmod(0o755)
    return str(fake)


def main(work):
    binary = str(Path(sys.argv[1]).resolve())
    a, b = work / 'nodeA', work / 'nodeB'
    a.mkdir()
    b.mkdir()
    scene, output = a / 'tiny.blend', a / 'tiny.png'
    blender = prepare_scene(scene)
    (b / 'adapters.json').write_text(json.dumps({'overrides': {'blender': blender}}))
    env = dict(os.environ, OSMINIAI_FEED_BIND='127.0.0.1', OSMINIAI_NO_BLENDER='0')
    envs = {a: dict(env, OSMINIAI_NO_GPU='1', OSMINIAI_NO_BLENDER='1'), b: env}
    urls, keys, servers = {}, {}, []

    def cli(home, *args, check=True):
        p = subprocess.run([binary, '--home', home, 'servers', *args], env=envs[home],
                           text=True, capture_output=True, timeout=360)
        if check and p.returncode:
            raise RuntimeError(p.stdout + p.stderr)
        return p

    def request(home, body=None, expected=200):
        route = 'info' if body is None else 'render'
        req = urllib.request.Request(urls[home] + '/api/servers/link/' + route,
                                     data=None if body is None else json.dumps(body).encode(),
                                     headers={'Authorization': 'Bearer ' + keys[home],
                                              'Content-Type': 'application/json'})
        try:
            response = urllib.request.urlopen(req, timeout=5)
        except urllib.error.HTTPError as exc:
            response = exc
        with response:
            data = json.load(response)
            assert response.status == expected, (response.status, data)
            return data

    try:
        for home in (a, b):
            feed = port()
            (home / 'companion.json').write_text(json.dumps({'remote_port': feed}))
            urls[home] = f'http://127.0.0.1:{feed}'
            cli(home, 'name', '--name', home.name)
            cli(home, 'link-code')
            keys[home] = (home / 'servers/link-code.txt').read_text().strip().split('.')[-1]
            with (home / 'serve.log').open('w') as log:
                servers.append(subprocess.Popen([binary, '--home', home, '--no-mini', '--no-update-check',
                                                'serve', '--bind', f'127.0.0.1:{port()}'],
                                                env=envs[home], stdout=log, stderr=subprocess.STDOUT))
            for _ in range(100):
                if servers[-1].poll() is not None:
                    raise RuntimeError((home / 'serve.log').read_text())
                try:
                    info = request(home)
                    break
                except OSError:
                    time.sleep(0.3)
            else:
                raise TimeoutError(f'{home} feed not ready')
            assert info['has_blender'] == (home == b) and not info['allow_render'], info
            assert home != a or not info['has_gpu']

        for home, peer in ((a, b), (b, a)):
            cli(home, 'add', '--name', peer.name, '--code-file', peer / 'servers/link-code.txt', '--url', urls[peer])
        job = {'tool': 'headless_blender_render', 'job_id': 'demo', 'scene': scene.name}
        assert 'allow-render on' in request(b, job, 403)['error']
        render = ('render', '--scene', scene, '--output', output, '--engine', 'CYCLES')
        failed = cli(a, *render, check=False)
        message = failed.stdout + failed.stderr
        assert failed.returncode and 'no linked PC' in message and 'allow-render on' in message, message
        cli(b, 'allow-render', 'on')
        assert request(b)['allow_render']
        for invalid in ({'tool': 'shell'}, {'tool': 'headless_blender_python'}, {'command': 'shell'},
                        {'script': 'evil.py'}, {'args': ['--python', 'evil.py']}, {'job_id': '../bad'},
                        {'output': '../bad'}, {'scene': '/bad'}, {'scene': 'notes.txt'}):
            request(b, dict(job, **invalid), 400)
        put = urllib.request.Request(
            urls[b] + '/api/servers/link/put?path=../escape.txt&sha256=' + '0' * 64 + '&offset=0&size=1',
            data=b'x', method='PUT', headers={'Authorization': 'Bearer ' + keys[b]})
        try:
            urllib.request.urlopen(put, timeout=5)
            raise AssertionError('path escape was accepted')
        except urllib.error.HTTPError as exc:
            assert exc.code == 400, exc.code
        assert not (b.parent / 'escape.txt').exists()
        result = json.loads(cli(a, *render, '--json').stdout)
        assert result['ok'] and result['peer'] == b.name, result
        remote, = (b / 'received/render-jobs').glob('*/out/*.png')
        data = output.read_bytes()
        assert len(data) > 8 and data.startswith(b'\x89PNG\r\n\x1a\n')
        digest = hashlib.sha256(data).hexdigest()
        assert digest == hashlib.sha256(remote.read_bytes()).hexdigest()
        assert '--disable-autoexec' in result.get('args', []), result.get('args')
        shutil.copy2(output, work.parent / 'rendered.png')
        print(f'PASS: rendered on linked PC: {len(data)} bytes, SHA-256 {digest}')
        print('BLENDER:', blender)
        if Path(blender).name != 'stand-in' and 'stand-in' not in str(blender):
            outside = work / 'outside-escape'
            outside.mkdir(exist_ok=True)
            evil = a / 'escape.blend'
            maker = f"""
import bpy
scene = bpy.context.scene
scene.render.filepath = {str(outside / 'abs')!r}
scene.use_nodes = True
tree = getattr(scene, 'node_tree', None) or getattr(scene, 'compositing_node_group', None)
if tree is None and hasattr(scene, 'compositing_node_group'):
    tree = bpy.data.node_groups.new('Comp', 'CompositorNodeTree')
    scene.compositing_node_group = tree
if tree is not None:
    node = tree.nodes.new('CompositorNodeOutputFile')
    if hasattr(node, 'base_path'):
        node.base_path = {str(outside)!r}
    if hasattr(node, 'directory'):
        node.directory = {str(outside)!r}
    try:
        nested = tree.nodes.new('CompositorNodeGroup')
        group = bpy.data.node_groups.new('NestedComp', 'CompositorNodeTree')
        nested.node_tree = group
        inner = group.nodes.new('CompositorNodeOutputFile')
        if hasattr(inner, 'base_path'):
            inner.base_path = {str(outside / 'nested')!r}
        if hasattr(inner, 'directory'):
            inner.directory = {str(outside / 'nested')!r}
    except Exception as exc:
        print('NESTED_GROUP_SKIPPED', type(exc).__name__)
bpy.ops.wm.save_as_mainfile(filepath={str(evil)!r})
"""
            subprocess.run([blender, '-b', '--factory-startup', '--python-exit-code', '1', '--python-expr', maker], check=True, timeout=120)
            escaped = cli(a, 'render', '--scene', evil, '--output', a / 'escape.png', '--engine', 'CYCLES', check=False)
            leaked = list(outside.glob('*'))
            print('ESCAPE_OUTSIDE_FILES', [x.name for x in leaked])
            assert not leaked, leaked
            print('PASS: remote render did not write outside the job folder')
    finally:
        for server in servers:
            server.terminate()
            try:
                server.wait(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()


if __name__ == '__main__':
    if len(sys.argv) > 2:
        root = Path(sys.argv[2]).resolve()
        root.mkdir(parents=True, exist_ok=True)
        main(Path(tempfile.mkdtemp(dir=root)))
    else:
        with tempfile.TemporaryDirectory() as tmp:
            main(Path(tmp))
