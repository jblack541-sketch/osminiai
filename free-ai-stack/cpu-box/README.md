# Always-on free CPU box

A small free Linux machine can keep the LiteLLM router and background tools running when your PC is off. It only handles **cloud** routes (`reasoning`, `fast`, `cloud-burst`). The `local-private` route is removed on the cloud box, so private work always stays on your PC.

| Option | Free allowance | Notes |
| --- | --- | --- |
| Oracle Cloud Always Free | Ampere A1 Arm: 2 OCPUs and 12 GB RAM total, 200 GB storage, generous monthly outbound traffic | Sign-up asks for a card for identity checks. Arm capacity can be unavailable in busy regions. Oracle may reclaim instances that stay idle for 7 days. |
| Lightning AI | One free CPU Studio (about 4 CPUs, 16 GB), runs 24/7 but must be restarted every 4 hours | Sleeps after about 10 idle minutes. Needs a real phone number. Free GPU credits are no longer included. |

## Setup

1. Create the machine (Ubuntu on Oracle Arm, or a Lightning CPU Studio) and open its terminal.
2. Use a fresh copy of `free-ai-stack` from the public download. Never upload your local settings, keys or private files.
3. Run:

```bash
cd free-ai-stack
bash cpu-box/setup-ubuntu-arm.sh
```

4. The first run creates `.env`. Edit it (`nano .env`) and add only your cloud API keys plus a `LITELLM_MASTER_KEY`. Run the script again.
5. Connect from your PC through an SSH tunnel, so the router is never open to the internet:

```bash
ssh -L 4001:127.0.0.1:4000 <user>@<your-box-address>
```

Then use `http://127.0.0.1:4001/v1` for non-private work. Keep the local switchboard address separate.

## Keep it running (Oracle, systemd)

Create `/etc/systemd/system/free-stack-router.service` (adjust the user and path):

```ini
[Unit]
Description=OSminiAI free-stack router
After=network-online.target

[Service]
User=ubuntu
WorkingDirectory=/home/ubuntu/free-ai-stack
ExecStart=/bin/bash /home/ubuntu/free-ai-stack/cpu-box/setup-ubuntu-arm.sh
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now free-stack-router
```

## Lightning AI

Lightning restarts free Studios every 4 hours and sleeps when idle, so start the router again after a restart, or add the start command to the Studio's startup settings if available. Use it for experiments and background jobs rather than anything that must never stop.

## Privacy

- Put only cloud provider keys on the cloud box. Never copy private files, private prompts or local model data there.
- Keep the router bound to `127.0.0.1` and reach it through SSH. Do not open port 4000 in the cloud firewall.
