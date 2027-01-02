# OSminiAI v1.9.29

## What's new in v1.9.29

- **Bypass Watchdog: OSminiAI now notices when a bot skips it.** The running app checks every 12 seconds for bot jobs that start Google Chrome or Microsoft Edge in automation mode instead of using OSminiBrowser. When it finds one, it works out which bot started it, sends that bot a wake-up ping, posts a note to Team, and shows a notice in the app that you can dismiss. No popup windows.
- The optional **auto-stop** setting can also stop the caught job. It is off by default, and it never stops important system programs.
- New commands: `osminiai watchdog status`, `osminiai watchdog scan` (add `--dry-run` to look without changing anything) and `osminiai watchdog test --bot NAME`. Settings has a new Bypass Watchdog section.
- **OSminiBrowser can measure frame rates above 60 fps.** The browser adapter has a new `uncapped_fps: true` option (command line: `--uncapped-fps`) that turns off the browser's 60 Hz limit, so tests can check targets like 100 fps. It is off by default. There is also a new `uncapped-fps` skill.
- Everything from 1.9.28 is included.
- Android Mini is now version 1.9.29 (version code 29).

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

> **Upgrading Mini from 1.9.17 or older?** Uninstall the old Mini app once, install 1.9.29, then scan the pairing code again. Mini 1.9.18 through 1.9.28 can update in place.
