# OSminiAI Free AI Stack

A free, multi-provider AI setup for OSminiAI, split into five lanes. Reasoning and coding go to free cloud APIs, heavy GPU jobs go to Modal, batch experiments go to Kaggle or Colab, an optional always-on CPU box runs the router, and private work stays on your own PC.

This kit contains **no API keys and no personal information**. Keys go only into a local `.env` file that you create from `.env.example`.

## The five lanes

| Lane | Where it runs | Use it for | Private work? |
| --- | --- | --- | --- |
| 1. Reasoning and coding | Google AI Studio, NVIDIA NIM, OpenRouter `:free`, Groq, OpenCode Zen | Planning, coding, long reasoning, quick answers | No. Cloud providers may log or train on free-tier prompts. |
| 2. Cloud GPU burst | Modal (Starter plan, monthly free credits, per-second billing, scales to zero) | Picture-to-3D with ComfyUI Pixal3D, optional larger open LLM; runs only for a job the owner approves | No |
| 3. Batch notebooks | Kaggle (about 30 GPU hrs/week, 2x T4), Google Colab (1x T4) | Manual batch runs and model tests inside the notebook | No |
| 4. Always-on CPU box | Oracle Cloud Always Free (Arm), Lightning AI CPU Studio | Hosting the LiteLLM router and background tools 24/7 | No |
| 5. Local private lane | Your PC: Ollama on `127.0.0.1:11434`, ComfyUI on `127.0.0.1:8188` | Anything private, personal or adult | **Yes. Only here.** |

## Let your AI set it up for you

Paste this into any AI assistant you use inside OSminiAI, even a free one, with the `free-ai-stack` folder available:

```text
Set up the OSminiAI Free AI Stack for me. Read free-ai-stack/AGENT-SETUP.md and follow it step by step.
Run the installer, help me add my free API keys straight into .env without showing them, then start the router and run the smoke test.
Tell me which lanes passed, and never print any key or token.
```

If the `setup-free-stack` skill is installed, you can also just say "set up the free AI stack". The skill writes the setup steps into the workspace for your agent to follow.

## Easiest path: let an AI install it

1. Open `AI-INSTALL-PROMPT.md`, copy the whole prompt, and paste it into OSminiAI (or any AI assistant) together with this folder.
2. Tell it which lanes you want.
3. When it asks for a key, type the key into the local `.env` file yourself, or paste it only into that file. Never paste keys into a chat you do not control.

## Manual quick start (router on your PC)

Windows (PowerShell):

```powershell
Copy-Item .env.example .env
notepad .env          # paste your keys, save
.\router\start-local.ps1
```

Linux / macOS:

```bash
cp .env.example .env
nano .env             # paste your keys, save
bash router/start-local.sh
```

The router listens on `http://127.0.0.1:4000/v1` and speaks the OpenAI API. Use `LITELLM_MASTER_KEY` as the API key. Model groups:

| Ask for model | Goes to |
| --- | --- |
| `reasoning` | Best free reasoning models, with automatic fallback to the next provider |
| `fast` | Quick free models for short answers |
| `local-private` | Your local Ollama model only. Never falls back to the cloud. |
| `cloud-burst` | Old Modal LLM address; OSminiAI does not start it. Cloud chat runs only as an approved job |

Test it:

```bash
curl http://127.0.0.1:4000/v1/chat/completions \
  -H "Authorization: Bearer $LITELLM_MASTER_KEY" \
  -H "Content-Type: application/json" \
  -d '{"model":"reasoning","messages":[{"role":"user","content":"Say hello in one sentence."}]}'
```

Point any OpenAI-compatible client (including tools you run through OSminiAI) at base URL `http://127.0.0.1:4000/v1`.

## Folder guide

| Path | What it is |
| --- | --- |
| `AGENT-SETUP.md` | Step-by-step playbook an AI agent follows to install, add keys, optionally set up Modal sign-in, and verify |
| `install.ps1`, `install.sh` | One-command bootstrap for Windows and for Linux / macOS. Safe to run again. |
| `start-router.bat`, `start-router.sh` | Start the local router |
| `smoke-test.ps1`, `smoke-test.sh` | Check the router and print PASS, SKIP, or FAIL for each lane |
| `skills/` | `free-stack.json` and `setup-free-stack.json`, copied into OSminiAI's skills folder by the installer |
| `AI-INSTALL-PROMPT.md` | Copy-paste prompt so an AI installs and configures the lanes you choose |
| `.env.example` | Placeholder settings. Copy to `.env` and fill in locally. |
| `router/` | LiteLLM config, Docker Compose file, and start scripts for Windows and Linux |
| `modal/` | On-demand picture-to-3D (ComfyUI Pixal3D) and big-model chat jobs, 3D license notes, plus the old endpoints kept only for reference |
| `notebooks/` | Kaggle and Colab batch templates (no tunnels, no servers) |
| `cpu-box/` | One-command setup for Oracle Cloud Always Free or Lightning AI CPU Studio |
| `osminiai-skill/free-stack/` | `SKILL.md` routing guide, plus `free-stack.json`, an importable OSminiAI skill recipe |
| `osminiai-skill/setup-free-stack.json` | Importable OSminiAI skill that writes the setup playbook into the workspace |

## Privacy rules

- Private, personal or adult prompts and images go **only** to `local-private` (Ollama) and local ComfyUI. The router never falls back from `local-private` to a cloud model.
- Free cloud tiers often log prompts and may use them to improve models. Send them only non-private work.
- Keep keys in `.env` or in Modal Secrets. Never commit `.env`, never paste keys into notebooks you share, and never put keys in screenshots.
- Kaggle and Colab are for batch jobs run inside the notebook. Do not expose them as servers through tunnels (see `notebooks/` notes and the Kaggle rules below).
