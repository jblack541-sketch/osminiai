# Free cloud server (always-on free CPU box)

A small free Linux machine can keep OSminiAI agents and the switchboard (LiteLLM router) running when your PC is off. Only **cloud** AI lanes run there. No agent moves unless you pick it. Private, 18+ and local-only agents are never picked by default; if you pick one, you get one short warning that the agent and its data will leave this PC and that the provider's rules apply. Cloud AI keys are copied only if you add `--copy-keys` after saying yes.

The easiest way is to let your AI do it: open **Free AI Stack** in OSminiAI and press **Copy cloud server setup message**. The full guide for any AI is [CLOUD-SERVER-GUIDE.md](CLOUD-SERVER-GUIDE.md).

| Option | Free allowance | Notes |
| --- | --- | --- |
| Oracle Cloud Always Free | Ampere A1 Arm: 2 OCPUs and 12 GB RAM total, 200 GB storage, 10 TB outbound traffic a month, home region only | Sign-up asks for a card for identity checks. "Out of host capacity" can happen in busy regions. Oracle may reclaim instances that stay idle for 7 days (CPU, network and memory all under 20%). No graphics card. |
| Lightning AI | One free CPU Studio, 16 GB, "runs 24/7 but requires restart every 4 hours" | Restarts every 4 hours, so agents would stop until it is started again. Use it only for experiments. |

Two small AMD micro instances (1 GB each) also exist on Oracle, but 1 GB is too little for the switchboard plus agents.

## Everyday use (from your PC, in `free-ai-stack/`)

| What | Command |
| --- | --- |
| Make the sign-in key | `python3 cpu-box/cloud-server.py prepare` |
| Install or repair | `python3 cpu-box/cloud-server.py install --address <ip> --yes` |
| Check | `python3 cpu-box/cloud-server.py test` |
| Which agents can move | `python3 cpu-box/cloud-server.py agents` |
| Move an agent (asks for approval) | `python3 cpu-box/cloud-server.py move --agent "<name>" --yes` |
| Give it a job | `python3 cpu-box/cloud-server.py queue --agent "<name>" --message "<job>"` |
| Read results | `python3 cpu-box/cloud-server.py jobs` |
| Open the cloud dashboard | `python3 cpu-box/cloud-server.py open` then http://127.0.0.1:7431 |
| Bring an agent back | `python3 cpu-box/cloud-server.py bring-back --agent "<name>" --yes` |
| Stop / start | `python3 cpu-box/cloud-server.py stop` / `start` |
| Remove from the server | `python3 cpu-box/cloud-server.py remove --yes` |

To reach the cloud switchboard directly, use a tunnel on port 4001 so it does not clash with the switchboard on this PC:

```bash
ssh -L 4001:127.0.0.1:4000 <user>@<your-box-address>
```

Then use `http://127.0.0.1:4001/v1` for non-private work.

## Manual setup on the server (optional)

If you prefer to work on the server yourself, copy a fresh kit from the public download (never upload your local settings, keys or private files) and run:

```bash
cd free-ai-stack
bash cpu-box/setup-ubuntu-arm.sh
```

The script is safe to run again. It installs background services (`osminiai-cloud-router`, `osminiai-cloud-agents`, `osminiai-cloud-worker`) that restart after a failure or reboot. `bash cpu-box/setup-ubuntu-arm.sh --foreground` runs only the switchboard in the terminal, as older versions did.

## Safety and privacy

- Sign-in uses a key, never a password. The private key stays on your PC.
- Services listen on `127.0.0.1` only. Do not open any port except SSH (22) in the cloud firewall.
- The server's `.env` is private (mode 600). Keys are never printed.
- The private lane (`local-private`) is removed from the cloud switchboard.
- Neither switchboard has a Modal route. The owner approves each rented job separately in **OSminiAI > Free AI Stack > Cloud GPU jobs**.
- Use a fresh copy of `free-ai-stack` from the public download. Never upload your local settings, keys or private files.
- An agent on the server keeps its permissions (read-only stays read-only). It is paused on the PC until you bring it back.
- Team: the Team hub is the dashboard on your PC, so Team messages to the PC are not delivered while it is off. Queued jobs still run on the server.
