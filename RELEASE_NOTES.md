# OSminiAI v1.9.28

## What's new in v1.9.28

- **Bots pick the best model for each job by themselves.** Built-in agents, Team bot jobs, skills and the command line now share one model picker. It chooses by the kind of job, how much text is involved, whether the provider allows the content, and cost. It uses free models unless you turn paid models on, and it uses your local models when your PC is idle. Each pick shows a plain line in Activity, for example "Picked Kilo (free) for coding; your PC is busy."
- **Model routing now lives in Settings.** The separate Auto Agent tab is gone. Its controls are in Settings, under Overview, in the Model routing section.
- New commands: `osminiai team run --bot NAME --task TEXT`, `osminiai run --task TEXT` and `osminiai agent pick --task TEXT` (preview the pick without running). New endpoints: `POST /api/bots/pick`, `POST /api/bots/run` and `POST /api/team/run`.
- A skill or job started after a local model was loaded reuses that loaded model instead of going online, and Activity says why an online model was picked.
- **Builds are faster.** Everyday development and test builds skip optimization and debug info, and the release builds on GitHub run their tests alongside packaging and reuse cached dependencies.
- Everything from 1.9.27 is included.
- Android Mini is now version 1.9.28 (version code 28).

## Know these limits up front

- **Model picking:** Switching from one online model to another when a provider is really busy has only been tested with a simulated busy provider. Local-model picking has only been tested on an NVIDIA PC.

## Know these limits up front

- **Local models:** Not yet tested with the real ComfyUI or a fullscreen game running, with LM Studio, or on a PC without an NVIDIA graphics card. Those cases are covered by simulated tests only.

## Know these limits up front

- **Auto Agent:** Not yet tested running inside the Windows desktop app before release (checked during install). Free providers that need keys (Munito, DL.new, Gemini, Cloudflare, Requesty, Groq, Vaaya) were not tested live with real keys. With zero keys only Kilo Gateway is available online.

## Know these limits up front

- **Tool detection:** Not yet tested on macOS, and a closed ComfyUI Desktop install is not detected (if ComfyUI Desktop is already open, OSminiAI detects and uses it).
- **Watch screen:** The desktop view is not a live stream — each screenshot requires your approval. Team bots and connected apps were not tested with real ones yet. **Stop** takes effect after the current step finishes. Tested on Linux and Windows only.
- **Android Mini companion:** Tested only on an Android 14 Pixel 6 emulator with a mocked model. Paid choice cards, real media, voice, and the floating bubble were not tested end to end. There is no iOS app. Private agents cannot be controlled from the phone unless you opt in on your PC with `osminiai host phone-control allow` (off by default).
- **Platform notes (carried from 1.9.20):** There is no macOS build yet (Windows x86_64, Linux x86_64, Linux ARM64, and Android Mini only). Online image and video services have only been tested against stand-ins, and online video is paid only. ComfyUI Desktop is not auto-started (auto-start covers Windows Portable and Git + venv; Linux auto-start is unit-tested only). Local chat pauses during local image or video generation on small graphics cards (12 GB VRAM or less). Catalog image and video models have not been tested on real hardware yet. Editor-format ComfyUI workflows with subgraphs, Reroute/PrimitiveNode, or muted/bypassed nodes need **Export (API)** in ComfyUI. Linux Wayland input remains experimental. Android Mini does not include the desktop AI setup screens.

> **Upgrading Mini from 1.9.17 or older?** Uninstall the old Mini app once, install 1.9.28, then scan the pairing code again. Mini 1.9.18 through 1.9.27 can update in place.
