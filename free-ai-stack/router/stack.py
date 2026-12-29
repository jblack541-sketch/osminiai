"""Shared switchboard startup and checks. Never echo settings or error bodies."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import urllib.request

HERE = Path(__file__).resolve().parent
LOCAL = 'http://127.0.0.1:11434'
SERVICES = [
    ('Gemini', 'GEMINI_API_KEY', 'gemini-hydrogen'),
    ('Groq', 'GROQ_API_KEY', 'groq-gpt-oss-120b'),
    ('NVIDIA NIM', 'NVIDIA_NIM_API_KEY', 'nim-kimi'),
    ('OpenRouter', 'OPENROUTER_API_KEY', 'openrouter-intellect'),
]


def settings(text):
    result = {}
    for line in text.lstrip('\ufeff').splitlines():
        match = re.fullmatch(r'\s*(?:export\s+)?(\w+)\s*=\s*(.*)', line)
        if not match:
            continue
        key, value = match.groups()
        if value.startswith(('"', "'")):
            value = value[1:].partition(value[0])[0]
        else:
            value = re.split(r'(?:^|\s)#', value)[0]
        result[key] = value.strip()
    return result


def local_ok(env):
    model = env.get('LOCAL_OLLAMA_MODEL', '')
    return (env.get('OLLAMA_API_BASE', '').rstrip('/') == LOCAL
            and re.fullmatch(r'[\w./:-]+', model)
            and not re.search('cloud|embed|your-local-chat-model', model, re.I))


def modal_ok(env):
    return (env.get('MODAL_LLM_BASE_URL', '').startswith('https://')
            and env.get('MODAL_LLM_API_KEY'))


def choose_local(path, env, model):
    if env.get('LOCAL_OLLAMA_MODEL') not in ('', None, 'your-local-chat-model', model):
        sys.exit('Kept your existing private model. Check it in .env before changing it.')
    if not local_ok(dict(env, LOCAL_OLLAMA_MODEL=model)):
        sys.exit('Use a local Ollama address and a downloaded chat model.')
    req = urllib.request.Request(LOCAL + '/api/show', json.dumps({'model': model}).encode(),
                                 {'Content-Type': 'application/json'})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    with opener.open(req, timeout=10) as response:
        info = json.load(response)
    if info.get('remote_host') or info.get('remote_model') or 'completion' not in info.get('capabilities', []):
        sys.exit('Could not verify a downloaded chat model. Check ollama list and ollama show.')
    text = path.read_text(encoding='utf-8-sig')
    line = 'LOCAL_OLLAMA_MODEL=' + model
    text, count = re.subn(r'(?m)^[ \t]*(?:export[ \t]+)?LOCAL_OLLAMA_MODEL[ \t]*=.*$', line, text)
    path.write_text(text if count else text + '\n' + line + '\n', encoding='utf-8')
    print('Private chat model selected. Restart the switchboard.')


def normalize(env):
    # Older settings may omit the Ollama address or use localhost.
    base = (env.get('OLLAMA_API_BASE') or LOCAL).rstrip('/')
    if base in (LOCAL, 'http://localhost:11434'):
        env['OLLAMA_API_BASE'] = LOCAL
    return env


def filter_config(config, env):
    normalize(env)
    rows = []
    for row in config['model_list']:
        params = row['litellm_params']
        group = row['model_name']
        if group == 'local-private':
            if not local_ok(env):
                continue
            params['model'] = 'ollama_chat/' + env['LOCAL_OLLAMA_MODEL']
        elif group == 'cloud-burst':
            if not modal_ok(env):
                continue
        if all(env.get(v.removeprefix('os.environ/')) for v in params.values()
               if isinstance(v, str) and v.startswith('os.environ/')):
            rows.append(row)
    groups = {row['model_name'] for row in rows}
    if not groups.intersection({'fast', 'reasoning', 'local-private', 'cloud-burst'}):
        sys.exit('Chat not set up. Add one free key or an installed Ollama chat model in .env.')
    # LiteLLM rejects an unknown group before it can follow a fallback.
    if 'cloud-burst' not in groups:
        rows.extend(dict(row, model_name='cloud-burst') for row in rows.copy()
                    if row['model_name'] == 'reasoning')
    config['model_list'] = rows
    options = config['litellm_settings']
    options['fallbacks'] = [
        {source: targets} for rule in options['fallbacks'] for source, targets in rule.items()
        if source != 'local-private' and source in groups and set(targets) <= groups
    ]
    return config


def start(env, port, docker):
    import yaml
    template = (HERE / 'litellm_config.yaml').read_text(encoding='utf-8')
    config = filter_config(yaml.safe_load(template), env)
    runtime = (Path('/tmp') if docker else HERE) / '.litellm_config.runtime.yaml'
    runtime.write_text(yaml.safe_dump(config, sort_keys=False), encoding='utf-8')
    # Preserve additional settings the user saved in .env.
    for name, value in env.items():
        if name not in ('PATH', 'HOME', 'PYTHONPATH', 'OLLAMA_API_BASE'):
            os.environ[name] = value
    for name in ['LITELLM_MASTER_KEY', 'MODAL_LLM_BASE_URL', 'MODAL_LLM_API_KEY',
                 *(key for _, key, _ in SERVICES)]:
        os.environ[name] = env.get(name, '')
    os.environ['OLLAMA_API_BASE'] = 'http://host.docker.internal:11434' if docker else LOCAL
    exe = 'litellm' if docker else str(Path(sys.executable).with_name(
        'litellm.exe' if os.name == 'nt' else 'litellm'))
    print('Starting switchboard. Leave this window open. Use Refresh to check it.', flush=True)
    command = [exe, '--config', str(runtime), '--host', '0.0.0.0' if docker else '127.0.0.1',
               '--port', '4000' if docker else str(port)]
    if os.name == 'nt':
        sys.exit(subprocess.call(command))
    os.execvp(exe, command)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def request(url, key=None, model=None, timeout=4):
    try:
        req = urllib.request.Request(url)
        if model:
            req.add_header('Authorization', 'Bearer ' + key)
            req.add_header('Content-Type', 'application/json')
            req.data = json.dumps({'model': model, 'messages': [
                {'role': 'user', 'content': 'Say hello in one sentence.'}]}).encode()
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
        with opener.open(req, timeout=timeout) as response:
            if not model:
                return True
            return json.load(response)['choices'][0]['message']['content'].strip()
    except Exception:
        return None


def check(env, port, args):
    base = f'http://127.0.0.1:{port}'
    key = env['LITELLM_MASTER_KEY']
    online = request(base + '/health/liveliness')
    configured = (local_ok(env) or modal_ok(env)
                  or env.get('LOCAL_OLLAMA_MODEL') not in (None, '', 'your-local-chat-model')
                  or any(env.get(name) for _, name, _ in SERVICES))
    print('Switchboard:', 'working' if online else
          'failed. Start it and try again.' if configured else
          'not set up. Add one free key or a downloaded Ollama chat model.')
    if args.reply:
        text = online and request(base + '/v1/chat/completions', key, args.reply, 90)
        if not text:
            sys.exit('Reply failed. Check this model and restart the switchboard.')
        for name, secret in env.items():
            if secret and ('KEY' in name or 'TOKEN' in name):
                text = text.replace(secret, '[hidden]')
        print('Reply:', text)
        return

    working = failed = 0

    def probe(label, model, configured, fix, ready=True, direct=False):
        nonlocal working, failed
        if not configured:
            print(label + ': not set up.')
            return
        if direct:
            # Never count a router fallback as a Modal reply.
            answer = request(env['MODAL_LLM_BASE_URL'].rstrip('/') + '/chat/completions',
                             env['MODAL_LLM_API_KEY'], model, 240)
        else:
            answer = ready and online and request(base + '/v1/chat/completions', key, model, 90)
        if answer:
            print(label + ': working.')
            if model in ('reasoning', 'fast', 'local-private') and not direct:
                working += 1
        else:
            print(label + ': failed.', fix if online or direct else 'Start the switchboard and retry.')
            failed += 1

    local = env.get('LOCAL_OLLAMA_MODEL') not in (None, '', 'your-local-chat-model')
    probe('Private local AI', 'local-private', local,
          'Open Ollama or run ollama serve. Check the installed chat model and local address in .env.',
          local and local_ok(env) and request(LOCAL + '/api/tags'))
    fix = 'Check your internet connection, key, usage limits and model availability. Restart after changes.'
    for label, name, model in SERVICES:
        probe(label, model, env.get(name), fix)
    cloud = any(env.get(name) for _, name, _ in SERVICES)
    probe('Free cloud reasoning', 'reasoning', cloud, fix)
    probe('Free cloud quick answers', 'fast', cloud, fix)
    if not modal_ok(env):
        print('Modal chat: not set up.')
    elif args.test_modal:
        print('Modal GPUs require a valid payment method: https://modal.com/docs/guide/gpu')
        print('Starter includes $30/month compute credits. Extra usage is billed per second,')
        print('including loading and about 120 seconds after chat. https://modal.com/pricing')
        if input('Spend credits or incur charges for one direct chat test? Type YES: ') == 'YES':
            probe('Modal directly', 'burst-model', True,
                  'Check your Modal address and key.', direct=True)
        else:
            print('Modal chat: not tested.')
    else:
        print('Modal chat: saved, not tested. Testing requires permission.')
    if not working:
        sys.exit('No free or private chat choice verified. Set up one free key or local Ollama and retry.')
    if failed:
        sys.exit('Some checks failed. Use a working chat choice and follow the fixes above.')


def first_agent(args):
    # Fixed local OSminiAI address; never send the router password to this helper.
    base = f'http://127.0.0.1:{args.app_port}'
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())

    def api(path, data=None, timeout=15):
        req = urllib.request.Request(base + path)
        if data is not None:
            req.data = json.dumps(data).encode()
            req.add_header('Content-Type', 'application/json')
        with opener.open(req, timeout=timeout) as response:
            return json.load(response)

    model = 'local-private' if args.private else 'reason-fast'
    try:
        agents = api('/api/agents')
        agent = next((a for a in agents if a.get('name') == 'My assistant'
                      and a.get('model') == model
                      and a.get('base_url') == 'http://127.0.0.1:4000/v1'
                      and a.get('tool_mode') == 'off'
                      and not a.get('read_workspace_chat')
                      and not a.get('read_workspace_files')), None)
        if agent is None:
            agent = api('/api/agents', {
                'name': 'My assistant', 'base_url': 'http://127.0.0.1:4000/v1',
                'model': model, 'tool_mode': 'off',
                'read_workspace_chat': False, 'read_workspace_files': False})
        answer = api('/api/agents/' + agent['id'] + '/chat',
                     {'message': 'Say hello in one sentence.'}, 120)
        reply = answer.get('reply')
        if not reply:
            sys.exit('Agent created, but no reply arrived. See AGENT-SETUP.md, Step 7.')
        env = settings((HERE.parent / '.env').read_text(encoding='utf-8-sig'))
        for name, secret in env.items():
            if secret and ('KEY' in name or 'TOKEN' in name):
                reply = reply.replace(secret, '[hidden]')
        print('Agent ready: My assistant')
        print('Reply:', reply)
    except (OSError, ValueError, KeyError):
        sys.exit('Could not get an agent reply. Check OSminiAI and Step 7 of AGENT-SETUP.md.')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('action', choices=['start', 'docker', 'cloud', 'check', 'inspect', 'choose', 'agent'])
    parser.add_argument('--model', required=False)
    parser.add_argument('--reply', choices=['fast', 'reasoning', 'local-private'])
    parser.add_argument('--test-modal', action='store_true')
    parser.add_argument('--private', action='store_true')
    parser.add_argument('--app-port', type=int, default=7777)
    args = parser.parse_args()
    if args.action == 'agent':
        first_agent(args)
        return
    path = HERE.parent / '.env'
    env = normalize(settings(path.read_text(encoding='utf-8')) if path.is_file() else {})
    if args.action == 'inspect':
        for label, name, _ in SERVICES:
            print(label, 'key saved' if env.get(name) else 'not set up')
        print('Private chat:', 'model selected' if local_ok(env) else
              'not set up' if env.get('LOCAL_OLLAMA_MODEL') in (None, '', 'your-local-chat-model') else 'check settings')
        return
    if env.get('LITELLM_MASTER_KEY') in (None, '', 'change-me-to-a-long-random-string'):
        sys.exit('Switchboard not set up. Run the installer to create its password.')
    port = int(env.get('LITELLM_PORT') or 4000)
    if args.action == 'choose':
        choose_local(path, env, args.model or '')
    elif args.action == 'check':
        check(env, port, args)
    else:
        if args.action == 'cloud':
            env.pop('LOCAL_OLLAMA_MODEL', None)
        start(env, port, args.action == 'docker')


if __name__ == '__main__':
    try:
        main()
    except Exception:
        sys.exit('Switchboard failed. Check .env and rerun the installer. See AGENT-SETUP.md.')
