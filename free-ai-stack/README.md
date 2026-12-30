# OSminiAI Free AI Stack

## Start here

OSminiAI brings all of this together as one AI workstation: your PC for agents, private chat and pictures; free cloud AI; a cloud graphics card for heavy jobs; and an optional free cloud server for when your PC is off. The assistant asks what you want to do and checks your computer, then sets up and tests only the parts you need, one at a time. Paste the same message later to continue. Only you make accounts, enter keys or a payment card, and approve costs.

Pick **one** way to chat: a free online service for everyday questions, or a downloaded chat model for private work. You can add more later.

```text
Your OSminiAI workstation
You → your agent → switchboard on this PC (router)
                     ├─ Private chat on this PC (Ollama)
                     └─ Free cloud AI (Gemini, Groq, NVIDIA NIM, OpenRouter)

Also on your PC: pictures (ComfyUI)
Separate options: rented chat or picture to 3D | guided cloud server setup
Manual option: online notebooks
```

| Choice | Where your work goes and what it costs |
| --- | --- |
| Private local AI · Ollama | Chat on this PC for free. Needs an installed chat model. If Ollama stops, the request fails. It never switches to the cloud. |
| Free cloud AI | Quick replies or planning on other companies’ computers. Free within usage limits. Each service needs its own API key. Others you set up can take over when one fails or hits a limit. They may save messages or train AI on them. |
| Rent a graphics card · Modal | One approved chat request. Can cost money. No automatic retry on another service. |
| Images · ComfyUI | Make pictures for free on this PC. Open ComfyUI yourself. |
| Picture to 3D · ComfyUI Pixal3D | Choose a picture for one [Modal job](modal/README.md) to produce a `.glb` file. No Hugging Face account needed. |
| Notebooks · Kaggle and Colab | Upload a notebook to an online page and run several jobs yourself. Free within limits. |
| Cloud server · Oracle | [Guided setup](cpu-box/CLOUD-SERVER-GUIDE.md) for selected agents to work while your PC is off. Check free limits and prices. Keep private work local. |

**Private, personal or adult work:** use only local Ollama or local ComfyUI. Keep keys in `.env`, your private settings file. Never share it or paste keys in chat.

**The switchboard has no Modal route.** The owner approves each job separately in **OSminiAI > Free AI Stack > Cloud GPU jobs**. Modal [requires a payment method](https://modal.com/docs/guide/gpu). Usage beyond credits is billed per second, including loading. [Check current pricing](https://modal.com/pricing).

### Set up with any assistant

Copy this message or use **Free AI Stack → Copy setup message**:

```text
Set up my OSminiAI workstation and resume any earlier setup. Use the guide AGENT-SETUP.md in my existing free-ai-stack folder. If you can't find that folder, read https://raw.githubusercontent.com/jblack541-sketch/osminiai/main/free-ai-stack/AGENT-SETUP.md and get the files from https://github.com/jblack541-sketch/osminiai/archive/refs/heads/main.zip. Ask me in everyday words what I want to do, check what my computer can run, and recommend only what I need from these parts: my PC for agents, private chat and pictures; free cloud AI; a cloud graphics card for heavy jobs; and an optional free cloud server for when my PC is off. Set up and test one part at a time. If you can run commands on my computer, do the work yourself; if you can only chat, guide me one step at a time and wait for me. Keep my existing settings. Use OSminiAI's built-in features (browser, workspace, snapshots, skills, portable tools and Team) whenever they can do the job instead of separate tools; offer turning on Keep logins with my OK for signed-in websites; and if OSminiAI cannot do a job, use another tool and say why. Linux ARM64 includes the bundled OSminiBrowser and VROOOM. Blender has no official Linux ARM64 build, so run heavy Blender renders on the person's own PC with Blender installed. Tell me plainly which steps only I can do: making accounts, entering keys or a payment card, and approving costs. I will enter keys myself into the private .env file; never ask for them in chat or show them. Keep private, personal and adult work on my computer. Ask me before large downloads or anything that can cost money. Finish with a plain summary of what is working, what is not set up and what failed, then help me create my first agent and get one real reply.
```

For manual setup, follow [AGENT-SETUP.md](AGENT-SETUP.md). Already set up? Click **Start switchboard** if shown. Otherwise open this folder and double-click `start-router.bat` on Windows or run `bash start-router.sh` on macOS/Linux. For private chat open Ollama or run `ollama serve` too. Click **Refresh**. A running switchboard doesn't prove any AI can reply.

Open **Agents → + New Agent**, name it, choose **Free AI Stack switchboard** and select a working model below. Leave access read-only, click **Save agent** and send “Say hello in one sentence.”

| Model choice | Saved name | Switchboard group |
| --- | --- | --- |
| Free cloud AI for quick answers | `reason-fast` | `fast` |
| Free cloud AI for writing and planning | `reason-smart` | `reasoning` |
| Free cloud AI for writing and planning (same choice) | `reason-deep` | `reasoning` (same services) |
| Private chat on this PC | `local-private` | `local-private` |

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

- `install.ps1` / `install.sh` prepare the software and settings. `smoke-test.ps1` / `smoke-test.sh` report working, not set up or failed with a next step. They never test Modal.
- `router/` holds the LiteLLM template and start scripts. Restart after editing `.env`. Startup selects configured models only, preferring the installed Python environment over Docker. OpenAI-compatible apps use `http://127.0.0.1:4000/v1`, the group names above and the password stored as `LITELLM_MASTER_KEY`.
- `skills/` and `osminiai-skill/` contain reusable instructions. `setup-free-stack` writes the [setup message](AI-INSTALL-PROMPT.md). `free-stack` checks local programs.
- [Notebooks](notebooks/) are for jobs inside the notebook, never public servers or tunnels. See [CPU box](cpu-box/) for separate online hosting.
