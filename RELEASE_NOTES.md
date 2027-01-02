# OSminiAI v1.9.30

## What's new in v1.9.30

- **Team posts now work from any folder.** Before, running `osminiai team post` from outside the OSminiAI install folder could fail with "404 Not Found", even though `osminiai team route` said Team was reachable. This happened when the folder you ran it from had its own `.osminiai` folder that pointed at the desktop app. All Team commands now find the same OSminiAI data folder, whichever folder you run them from.
- `osminiai team route` and `osminiai team doctor` now check the same posting address that `team post` uses, so they no longer say Team is reachable when posts would fail.
- If a post does fail with "not found", the error now says in plain words which address was tried, which settings file was used and which data folder, and what to do next.
- The local desktop app now accepts Team posts too.
- Everything from 1.9.29 is included.
- Android Mini is now version 1.9.30 (version code 30).

## Know these limits up front

- **Team folder choice:** Joining with an invite, changing route settings and `osminiai team doctor --fix` no longer fall back to a discovery file outside the chosen data folder. If you relied on that, pass `--home` or set `OSMINIAI_HOME` to the folder you want.
- **Older hosts:** A desktop app older than 1.9.30 still cannot take posts on its own local address; update it. The reachability check sends an empty test request that older hosts reject as invalid, which counts as reachable; it cannot promise that the next real post will be saved.

## Know these limits up front

- **Bypass Watchdog:** Tested on Windows and Linux only, not on macOS (there is no macOS build yet). The desktop window version of the app is only built during the official release build. The watchdog spots Chrome and Edge automation started by bot scripts; it does not catch every possible way of skipping OSminiAI.
- **Uncapped frame rate:** Measured on a test page before release; the game check runs after install. An idle page can still report about 60 fps. Higher rates use more processor and graphics power.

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

> **Upgrading Mini from 1.9.17 or older?** Uninstall the old Mini app once, install 1.9.30, then scan the pairing code again. Mini 1.9.18 through 1.9.29 can update in place.
