# OSminiAI Free AI Stack

## Start here

OSminiAI brings all of this together as one AI workstation: your PC for agents, private chat and pictures; free cloud AI; a cloud graphics card for heavy jobs; and an optional free cloud server for when your PC is off. The assistant asks what you want to do and checks your computer, then sets up and tests only the parts you need, one at a time. Paste the same message later to continue. Only you make accounts, enter keys or a payment card, and approve costs.

Pick **one** way to chat: a free online service for everyday questions, or a downloaded chat model for private work. You can add more later.

```text
Your OSminiAI workstation
You → your agent → switchboard on this PC (router)
                     ├─ Private chat on this PC (Ollama)
                     ├─ Free cloud AI (Gemini, Groq, NVIDIA NIM, OpenRouter)
                     └─ Optional rented graphics card for chat (Modal)

Also on your PC: pictures (ComfyUI)
Planned: picture to 3D for agents | guided cloud server setup
Manual option: online notebooks
```

| Choice | Where your work goes and what it costs |
| --- | --- |
| Private local AI · Ollama | Chat on this PC for free. Needs an installed chat model. If Ollama stops, the request fails. It never switches to the cloud. |
| Free cloud AI | Quick replies or planning on other companies’ computers. Free within usage limits. Each service needs its own API key. Others you set up can take over when one fails or hits a limit. They may save messages or train AI on them. |
| Rent a graphics card · Modal | Extra computing power for chat online. Can cost money. Tries free cloud AI if missing or unavailable. |
| Images · ComfyUI | Make pictures for free on this PC. Open ComfyUI yourself. |
| Picture to 3D · planned ComfyUI Pixal3D | Planned and not available yet. Will turn a picture into a 3D object on Modal without a Hugging Face account; you approve each paid job. |
| Notebooks · Kaggle and Colab | Upload a notebook to an online page and run several jobs yourself. Free within limits. |
| Cloud server · Oracle | Optional free online computer for work while your PC is off. Guided setup is planned and not available yet. Check the host's limits and prices. Never for private work. |

**Private, personal or adult work:** use only local Ollama or local ComfyUI. Keep keys in `.env`, your private settings file. Never share it or paste keys in chat.

**Modal is optional.** A [valid payment method is required for graphics cards](https://modal.com/docs/guide/gpu). Starter is $0 with $30/month computing credits. Usage beyond credits is billed per second, including loading and about 120 seconds after the last chat request or 60 seconds for 3D. [Check current pricing](https://modal.com/pricing).

### Set up with any assistant

Copy this message or use **Free AI Stack → Copy setup message**:

```text
Set up my OSminiAI workstation and resume any earlier setup. Use the guide AGENT-SETUP.md in my existing free-ai-stack folder. If you can't find that folder, read https://raw.githubusercontent.com/jblack541-sketch/osminiai/main/free-ai-stack/AGENT-SETUP.md and get the files from https://github.com/jblack541-sketch/osminiai/archive/refs/heads/main.zip. Ask me in everyday words what I want to do, check what my computer can run, and recommend only what I need from these parts: my PC for agents, private chat and pictures; free cloud AI; a cloud graphics card for heavy jobs; and an optional free cloud server for when my PC is off. Set up and test one part at a time. If you can run commands on my computer, do the work yourself; if you can only chat, guide me one step at a time and wait for me. Keep my existing settings. Tell me plainly which steps only I can do: making accounts, entering keys or a payment card, and approving costs. I will enter keys myself into the private .env file; never ask for them in chat or show them. Keep private, personal and adult work on my computer. Ask me before large downloads or anything that can cost money. Finish with a plain summary of what is working, what is not set up and what failed, then help me create my first agent and get one real reply.
```

For manual setup, follow [AGENT-SETUP.md](AGENT-SETUP.md). Already set up? Click **Start switchboard** if shown. Otherwise open this folder and double-click `start-router.bat` on Windows or run `bash start-router.sh` on macOS/Linux. For private chat open Ollama or run `ollama serve` too. Click **Refresh**. A running switchboard doesn't prove any AI can reply.

Open **Agents → + New Agent**, name it, choose **Free AI Stack switchboard** and select a working model below. Leave access read-only, click **Save agent** and send “Say hello in one sentence.”

| Model choice | Saved name | Switchboard group |
| --- | --- | --- |
| Free cloud AI for quick answers | `reason-fast` | `fast` |
| Free cloud AI for writing and planning | `reason-smart` | `reasoning` |
| Free cloud AI for writing and planning (same choice) | `reason-deep` | `reasoning` (same services) |
| Private chat on this PC | `local-private` | `local-private` |
| Rented cloud AI | `burst-llm` | `cloud-burst` |

### What do these words mean?

- **Agent:** an assistant with instructions and permissions you choose.
- **Model:** the AI that creates a reply.
- **Router:** the switchboard program on this PC that sends each request to your chosen AI.
- **API key:** a secret code that lets an app use your account.
- **Local:** on this PC. **Cloud:** on someone else’s computer online.
- **GPU:** a graphics chip that can speed up AI.
- **Ollama:** an app for running AI models on this PC.
- **ComfyUI:** an app for making images.
- **Modal:** an online service that rents computing time.
- **Fallback:** another AI tried when the first one fails.

### Files and connections

- `install.ps1` / `install.sh` prepare the software and settings. `smoke-test.ps1` / `smoke-test.sh` report working, not set up or failed with a next step. Modal checks require separate consent.
- `router/` holds the LiteLLM template and start scripts. Restart after editing `.env`. Startup selects configured models only, preferring the installed Python environment over Docker. OpenAI-compatible apps use `http://127.0.0.1:4000/v1`, the group names above and the password stored as `LITELLM_MASTER_KEY`.
- `skills/` and `osminiai-skill/` contain reusable instructions. `setup-free-stack` writes the [setup message](AI-INSTALL-PROMPT.md). `free-stack` checks local programs.
- [Notebooks](notebooks/) are for jobs inside the notebook, never public servers or tunnels. See [CPU box](cpu-box/) for separate online hosting.
