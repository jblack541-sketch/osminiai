# OSminiAI v1.9.20

> Note: v1.9.19 was never published (its Windows build failed a timing test), so v1.9.20 is the next release after v1.9.18.

## Know these limits up front

- **Online image and video services have only been tested against stand-ins** (not yet verified against live cloud image/video APIs).
- **Online video is paid only.** No major service currently offers a reliable free online video API without a payment card. Paid requests always show the choice card first and require your approval before anything is sent.
- **ComfyUI Desktop is not auto-started.** If ComfyUI Desktop is already open, OSminiAI uses it; automatic start currently covers Windows Portable and Git + venv ComfyUI installs.
- **Local chat pauses during local image or video generation on small graphics cards** (12 GB VRAM or less) so your GPU is not overloaded.
- **Catalog image and video models have not been tested on real hardware yet.** Real-PC verification used existing ComfyUI workflows.
- **Platform notes:** There is no macOS build yet (Windows x86_64, Linux x86_64, Linux ARM64, and Android Mini only). ComfyUI auto-start and workflow discovery were verified on Windows Portable; Linux Git + venv auto-start is unit-tested only. Editor-format ComfyUI workflows with subgraphs, Reroute/PrimitiveNode, or muted/bypassed nodes cannot be converted automatically and need **Export (API)** in ComfyUI. Linux Wayland input remains experimental. Android Mini is a phone companion and does not include the desktop AI setup screens.

> **Upgrading Mini from 1.9.17 or older?** Uninstall the old Mini app once, install 1.9.20, then scan the pairing code again. (If you already installed Mini 1.9.18, 1.9.20 updates in place normally.)

## What's new in v1.9.20

- **Redesigned Agents and AI layout.** Chat is now the main view with an agent sidebar, inline approvals, a clean **Agent details** drawer, and a dedicated **AI setup** page organized into **This PC**, **Free cloud AI**, **Rented GPU jobs**, and **Servers & other computers**.
- **Plain-language image and video generation.** Ask any normal agent (including the built-in Workspace Assistant) for an image in plain English. OSminiAI checks in order: an installed local model, a saved custom workflow, ComfyUI workflows already on your PC, free online services, and only then offers an in-chat choice card before any paid approval.
- **Finds your existing ComfyUI workflows (read-only).** OSminiAI lists workflows saved in ComfyUI's `user/default/workflows` folder and nearby setup/workflow folders without ever modifying or moving your files. API-format text-to-image workflows are used automatically; editor-format workflows are converted automatically via the running ComfyUI's `/object_info` (or shown with a plain "Export (API)" hint when conversion isn't safe).
- **Automatic ComfyUI start and GPU memory handoff.** When ComfyUI is installed but closed, AI setup shows **auto-start ready** and OSminiAI starts ComfyUI automatically when needed, unloads local chat models on small GPUs first, and frees VRAM after the image finishes.
- **Online images & video settings and paid choice card.** Configure Cloudflare Workers AI (confirmed free tier), xAI, fal.ai, OpenRouter, Google Gemini, or an OpenAI-compatible image endpoint in **AI setup -> Free cloud AI -> Online images & video**. When only a paid route is left (including if a free online provider fails), OSminiAI shows an in-chat choice card first — paid approval is only queued after you pick **Use paid online**. Private agents never send prompts online.
- **Clearer fresh-setup labels.** The top bar shows **App running** instead of **Online**, agents show **No AI connected yet** when no router or Ollama is running, and agent proposals stay scoped to the agent that suggested them.
- **Android Mini companion 1.9.20 (`versionCode` 20).** Signed with the same pinned Mini release key as 1.9.18.
