# OSminiAI v1.9.27

## What's new in v1.9.27

- **Command-line Auto Agent jobs go through the running app.** When the desktop app (or `osminiai ui`) is open, `osminiai agent run`, `status`, `cancel`, `resume`, `providers` and `export` from the command line now use that running app and its data, and the job shows up in the app's Activity. Before, a command-line job ran separately and did not appear there.
- **Local models join the free mix when your PC is idle.** Before each step the Auto Agent checks your graphics card, processor, free memory and running programs. When the PC is idle, your local Ollama or LM Studio models go first. When the PC is busy (for example ComfyUI, Blender or a game is running), it leaves your computer alone and uses the free online models, and it can switch back later in the same job.
- The Auto Agent tab has a switch and a choice for local models: **Only when idle** (the default), **Prefer local always**, or **Never**, plus a live readout of your PC's load.
- Local Ollama models are sized to fit on your graphics card, and a model that is already loaded is reused.
- Right after a local job, the load left over from that job no longer makes the next job go online when the PC is really idle.
- The Auto Agent will not call a job finished if a file it was asked to make is missing; it asks the model to create it.
- New `osminiai agent cancel RUN_ID` command. `--json` can go before or after `agent`.
- Everything from 1.9.26 is included.
- Android Mini is now version 1.9.27 (version code 27).

## Know these limits up front

- **Local models:** Not yet tested with the real ComfyUI or a fullscreen game running, with LM Studio, or on a PC without an NVIDIA graphics card. Those cases are covered by simulated tests only.

## Know these limits up front

- **Auto Agent:** Not yet tested running inside the Windows desktop app before release (checked during install). Free providers that need keys (Munito, DL.new, Gemini, Cloudflare, Requesty, Groq, Vaaya) were not tested live with real keys. With zero keys only Kilo Gateway is available online.

## Know these limits up front

- **Tool detection:** Not yet tested on macOS, and a closed ComfyUI Desktop install is not detected (if ComfyUI Desktop is already open, OSminiAI detects and uses it).
- **Watch screen:** The desktop view is not a live stream — each screenshot requires your approval. Team bots and connected apps were not tested with real ones yet. **Stop** takes effect after the current step finishes. Tested on Linux and Windows only.
- **Android Mini companion:** Tested only on an Android 14 Pixel 6 emulator with a mocked model. Paid choice cards, real media, voice, and the floating bubble were not tested end to end. There is no iOS app. Private agents cannot be controlled from the phone unless you opt in on your PC with `osminiai host phone-control allow` (off by default).
- **Platform notes (carried from 1.9.20):** There is no macOS build yet (Windows x86_64, Linux x86_64, Linux ARM64, and Android Mini only). Online image and video services have only been tested against stand-ins, and online video is paid only. ComfyUI Desktop is not auto-started (auto-start covers Windows Portable and Git + venv; Linux auto-start is unit-tested only). Local chat pauses during local image or video generation on small graphics cards (12 GB VRAM or less). Catalog image and video models have not been tested on real hardware yet. Editor-format ComfyUI workflows with subgraphs, Reroute/PrimitiveNode, or muted/bypassed nodes need **Export (API)** in ComfyUI. Linux Wayland input remains experimental. Android Mini does not include the desktop AI setup screens.

> **Upgrading Mini from 1.9.17 or older?** Uninstall the old Mini app once, install 1.9.27, then scan the pairing code again. Mini 1.9.18 through 1.9.26 can update in place.
