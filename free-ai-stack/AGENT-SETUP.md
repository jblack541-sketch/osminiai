# Agent setup playbook: OSminiAI Free AI Stack

This file is written for an AI agent. Follow it from top to bottom on the user's own computer. It works for a small or free model, and for a browser agent, as long as you can run shell commands. A browser is optional.

The kit folder is the folder that contains this file. In the OSminiAI repository and release archives that folder is `free-ai-stack/`. Call it the kit root. Run every command from the kit root.

The result is a local router at http://127.0.0.1:4000/v1. Apps ask it for these model names:

| Model name | Where it goes |
| --- | --- |
| reasoning | Free cloud reasoning models, with fallback |
| fast | Free cloud models for short answers |
| local-private | The user's local Ollama model only. Never the cloud. |
| cloud-burst | Old Modal LLM address. OSminiAI does not start it; cloud chat runs only as an approved job |
| gemini-hydrogen, groq-gpt-oss-120b, nim-kimi, openrouter-intellect | One provider each, useful for testing |

## Never do

- Never print, echo, repeat, log, screenshot, upload, or paste an API key, token, or the contents of .env into chat or into any file that may be shared.
- Never run a command that prints .env, such as type .env, Get-Content .env, cat .env, or echo of a key variable.
- Never commit .env. It is already listed in .gitignore. Do not remove that line.
- Never ask the user to paste a key into the chat. Ask them to put it directly into .env, or, only with their approval and only if you can write the file yourself, save it without displaying it.
- Never send private, personal, or adult work to a cloud provider, Kaggle, or Colab. That work stays on this computer: Ollama at http://127.0.0.1:11434 and ComfyUI at http://127.0.0.1:8188. Modal jobs marked private or 18+ are the owner's choice: OSminiAI shows a warning in the approval, and only the owner's click starts the job.
- Never send sexual content involving minors to any cloud, including Modal.
- Never add a cloud model as a fallback for local-private.
- Never delete the user's files. Never change Ollama, ComfyUI, Open WebUI, or OSminiAI settings unless the user says yes.
- Never install system-wide software without asking first. The installer only writes inside the kit folder and copies two skill files.
- Never open tunnels or public servers.

Before each step, tell the user in one sentence what you are about to do.

## Step 0. See which computer this is

- If the shell is PowerShell or Command Prompt, use the Windows commands.
- If the shell is bash or zsh, use the Linux / macOS commands.
- Confirm the kit root contains install.ps1, install.sh, .env.example, and the router folder.

## Step 1. Run the installer

Windows:

    powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1

Linux or macOS:

    bash install.sh

The installer is safe to run again. It:

- finds Python 3.12 or 3.13, or uses uv if those are missing
- creates .venv and installs litellm[proxy] and the Modal CLI
- creates .env from .env.example if .env does not exist
- writes a random LITELLM_MASTER_KEY into .env if it is empty or still the placeholder, and does not print it
- checks Ollama at http://127.0.0.1:11434/api/tags and, if LOCAL_OLLAMA_MODEL is empty or still the placeholder, stores the first installed chat model
- checks ComfyUI at http://127.0.0.1:8188
- copies skills/free-stack.json and skills/setup-free-stack.json into the OSminiAI skills folder
- makes sure start-router.bat (Windows) or start-router.sh (Linux / macOS) exists

Skills folder detection:

- Windows: %USERPROFILE%\OSminiAI\.osminiai\skills, or OSMINIAI_HOME\skills if OSMINIAI_HOME is set
- Linux / macOS: $HOME/OSminiAI/.osminiai/skills, or $OSMINIAI_HOME/skills if set
- If the installer says it could not find the folder, ask the user where OSminiAI keeps its data, then run again:
  - Windows: powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -SkillsDir "PATH\TO\.osminiai\skills"
  - Linux / macOS: bash install.sh --skills-dir "PATH/TO/.osminiai/skills"
- If the user does not use OSminiAI, run with -NoSkills or --no-skills.

If Python is missing, tell the user and ask before installing Python 3.12 or uv. Do not install it yourself unless they agree.

Read the installer output. It does not contain secrets. Tell the user whether Ollama and ComfyUI were found.

## Step 2. Add the four free API keys

These four free tiers do not require a credit card. The user can skip any of them. A skipped provider simply shows SKIP in the smoke test.

| Variable in .env | Where the user creates the key | Free tier note |
| --- | --- | --- |
| GEMINI_API_KEY | https://aistudio.google.com/apikey | Google AI Studio free tier. No credit card. |
| GROQ_API_KEY | https://console.groq.com/keys | Groq free tier. No credit card. |
| OPENROUTER_API_KEY | https://openrouter.ai/settings/keys | Use models whose names end in :free. No credit card. |
| NVIDIA_NIM_API_KEY | https://build.nvidia.com | NVIDIA Build free endpoints. No credit card. Sign in, open a model, choose Get API Key. |

Preferred way, and the right way for a small model:

1. Give the user the table above.
2. Ask them to open .env in a local editor and paste each key after the equals sign, then save.
   - Windows: notepad .env
   - Linux: nano .env
   - macOS: open -e .env
3. Ask them to say "done" when the file is saved. Do not ask them to show you the keys.

If you have browser access and the user approves:

1. Ask first: "May I open the provider sites in the browser and save the keys into .env without showing them?"
2. The user signs in themselves. Do not ask for their password.
3. Create or copy the key on the provider page.
4. Write it into .env under the matching variable without displaying it, without putting it in the command line, and without saving it anywhere else.
5. If you cannot write the file without the key appearing on screen or in chat, stop and use the preferred way instead.

To check that a key was saved, without printing it, test only whether the value is empty:

Windows:

    powershell -NoProfile -Command "$m=@{}; Get-Content .env | ForEach-Object { if ($_ -match '^\s*([A-Z0-9_]+)=(.*)$') { $m[$matches[1]]=$matches[2].Trim() } }; foreach ($k in 'GEMINI_API_KEY','GROQ_API_KEY','OPENROUTER_API_KEY','NVIDIA_NIM_API_KEY') { if ($m[$k]) { \"$k is set\" } else { \"$k is empty\" } }"

Linux or macOS:

    python3 -c 'import pathlib
want = ["GEMINI_API_KEY", "GROQ_API_KEY", "OPENROUTER_API_KEY", "NVIDIA_NIM_API_KEY"]
vals = {}
for line in pathlib.Path(".env").read_text().splitlines():
    if "=" in line and not line.lstrip().startswith("#"):
        k, v = line.split("=", 1)
        vals[k.strip()] = v.strip()
for k in want:
    print(k, "is set" if vals.get(k) else "is empty")'

## Step 3. Optional Modal cloud GPU jobs (on only while a job runs)

Skip this step unless the user wants cloud GPU jobs for picture-to-3D or a larger chat model. Modal's Starter plan includes monthly credits, listed as $30 per month, and bills per second. Modal requires a payment card, unlike the four free API keys. Ask the user before starting. If they say no, go to step 4.

The rented GPUs stay off. One starts only when the user approves a single job in OSminiAI, under **Free AI Stack > Cloud GPU jobs**, and it shuts down when that job ends. Do not deploy anything to Modal.

1. Sign in to Modal with the kit's Modal command. This opens the user's browser. The user completes the sign-in.

       .venv\Scripts\modal.exe token new
       .venv/bin/modal token new

2. That is all. No Modal Secret, no endpoint token, no public URL, and no Hugging Face account or token is needed. Do not put Modal URLs in .env.

3. Never run `modal deploy`, and never run `modal run` on the job files yourself. Only the user's Approve click in OSminiAI starts a job.

4. If an old always-on app is still deployed (`free-stack-llm-burst` or `free-stack-trellis2`), tell the user. Stopping it needs the user's yes: `modal app stop <app-name>`.

Warning: an always-on public Modal address can be woken by any request, including automatic checks from other programs. The old setup used such addresses, and background checks woke the chat GPU.

3D licenses: the default 3D job uses ComfyUI's Pixal3D workflow. Pixal3D, the TRELLIS.2 decoders and BiRefNet are MIT, but the DINOv3 image encoder is under the DINOv3 License, which is not MIT. Show the user `modal/LICENSES-3D.md` before the first 3D job. Never accept a license for the user.

Jobs marked private or 18+ are allowed on Modal. The approval shows a warning that the job and its files leave this PC and go to Modal, Modal's rules apply, and this could limit or ban the account. The owner decides. Sexual content involving minors is refused.

## Step 4. Start the router and test every lane

Start the router. On Windows the start script stays in the foreground, so start it in the background if your tool waits for commands to finish.

Windows:

    start-router.bat

or, in the background:

    powershell -NoProfile -Command "Start-Process -FilePath .\start-router.bat -WindowStyle Minimized"

Linux or macOS, in the background:

    nohup bash start-router.sh > router.log 2>&1 &

Wait until the router answers, then run the smoke test.

Windows:

    powershell -NoProfile -ExecutionPolicy Bypass -File .\smoke-test.ps1

Linux or macOS:

    bash smoke-test.sh

The smoke test reads LITELLM_MASTER_KEY from .env and never prints it. It checks /health/liveliness, then tests these lanes:

- local-private
- groq-gpt-oss-120b
- gemini-hydrogen
- nim-kimi
- openrouter-intellect
- reasoning
- fast
- cloud-burst

Each lane prints PASS, SKIP, or FAIL.

- PASS: the lane answered.
- SKIP: that lane is not configured, for example its key is empty or Ollama is not running. A skip is not an error. cloud-burst is always skipped on purpose, because a test request would start a rented GPU.
- FAIL: the lane is configured but did not answer. Read the short reason. It is redacted, but do not paste raw provider errors into a shared place if you are unsure.

If the router itself says FAIL, start it and run the smoke test again.

## Step 5. Tell the user what is ready

Report, without any secret values:

- whether the router is running at http://127.0.0.1:4000/v1
- which lanes passed, were skipped, or failed
- whether the free-stack and setup-free-stack skills were installed, and where
- that private or adult work for the free cloud APIs, Kaggle and Colab must use local-private and local ComfyUI only; Modal jobs marked private or 18+ are allowed after the warning and the owner's approval
- that apps should use http://127.0.0.1:4000/v1 and the master key stored in .env, without quoting the key

If the user wants the older lane-by-lane prompt, AI-INSTALL-PROMPT.md is still in the kit.
