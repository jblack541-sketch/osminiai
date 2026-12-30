# Proposal for osminiai.org · Not published

## Get your first AI reply

OSminiAI brings all of this together as one AI workstation: your PC for agents, private chat and pictures; free cloud AI; a cloud graphics card for heavy jobs; and an optional free cloud server for when your PC is off. The assistant asks what you want to do and checks your computer, then sets up and tests only the parts you need, one at a time. Paste the same message later to continue. Only you make accounts, enter keys or a payment card, and approve costs.

Choose one way to start. **Private local AI** runs a downloaded chat model in Ollama on your PC for free. If it stops, chat stops. **Free cloud AI** needs one secret access code (API key). Gemini, Groq, NVIDIA NIM and OpenRouter run on other companies’ computers. They may keep messages or train on them. Use is free within limits. Other services you add can take over after a failure.

You → your agent (assistant) → the switchboard on this PC (router) → your chosen AI.

Keep private, personal and adult work only on local Ollama or local ComfyUI for pictures. Open ComfyUI separately. Online notebooks and an always-on computer are optional. Picture-to-3D on Modal runs only as a single job the owner approves in OSminiAI > Free AI Stack > Cloud GPU jobs. The free Oracle cloud server has a guided setup in free-ai-stack/cpu-box/CLOUD-SERVER-GUIDE.md.

Optional rented chat on Modal tries free cloud AI if unavailable. Modal requires a [valid payment method for a graphics card](https://modal.com/docs/guide/gpu). Starter costs $0 with $30 in monthly computing credits. Extra time is billed per second, including loading and about 120 seconds after chat or 60 seconds after 3D work. [Check current prices](https://modal.com/pricing).

### Copy setup message

Paste this into any AI assistant. Enter keys yourself in `.env`, the private settings file. Never put them in chat.

```text
Set up my OSminiAI workstation and resume any earlier setup. Use the guide AGENT-SETUP.md in my existing free-ai-stack folder. If you can't find that folder, read https://raw.githubusercontent.com/jblack541-sketch/osminiai/main/free-ai-stack/AGENT-SETUP.md and get the files from https://github.com/jblack541-sketch/osminiai/archive/refs/heads/main.zip. Ask me in everyday words what I want to do, check what my computer can run, and recommend only what I need from these parts: my PC for agents, private chat and pictures; free cloud AI; a cloud graphics card for heavy jobs; and an optional free cloud server for when my PC is off. Set up and test one part at a time. If you can run commands on my computer, do the work yourself; if you can only chat, guide me one step at a time and wait for me. Keep my existing settings. Use OSminiAI's built-in features (browser, workspace, snapshots, skills, portable tools and Team) whenever they can do the job instead of separate tools; offer turning on Keep logins with my OK for signed-in websites; and if OSminiAI cannot do a job, use another tool and say why. Linux ARM64 includes the bundled OSminiBrowser and VROOOM. Blender has no official Linux ARM64 build, so run heavy Blender renders on the person's own PC with Blender installed. Tell me plainly which steps only I can do: making accounts, entering keys or a payment card, and approving costs. I will enter keys myself into the private .env file; never ask for them in chat or show them. Keep private, personal and adult work on my computer. Ask me before large downloads or anything that can cost money. Finish with a plain summary of what is working, what is not set up and what failed, then help me create my first agent and get one real reply.
```

[Read the guide](https://raw.githubusercontent.com/jblack541-sketch/osminiai/main/free-ai-stack/AGENT-SETUP.md) · [Download ZIP](https://github.com/jblack541-sketch/osminiai/archive/refs/heads/main.zip)

Once ready, open **Agents → + New Agent**. Name it, choose **Free AI Stack switchboard**, select your working free cloud or private local model and leave access read-only. Click **Save agent**. Send “Say hello in one sentence.”
