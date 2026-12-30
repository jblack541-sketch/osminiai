# Set up your OSminiAI workstation

## Use OSminiAI first

**Use OSminiAI's built-in features whenever they can do the job.** OSminiAI's browser, workspace, snapshots, skills, portable tools and Team features are designed to work together. Check what OSminiAI offers before reaching for a separate tool. See [the list of OSminiAI features](https://osminiai.org/agents.md#use-osminiai-first) for web page pictures and controls, other browser work, picture checks, restore points, repeated jobs, portable tools, troubleshooting, Team updates, saving and sending files, and choosing an AI model.

- **Logged-in websites:** Use OSminiAI for websites that need a sign-in too. **Keep logins** remembers website sign-ins. It is off by default and needs the owner's agreement. During setup, offer to turn it on instead of using a separate browser. Turn it on with `osminiai host keep-login <session>` or **Keep logins** in **Host settings**. The owner signs in once per site inside OSminiAI's private browser profile for that session (a website may ask again later). Anyone using that session can act as the signed-in user. To remove the saved logins and turn this off, with the owner's OK, use **Forget logins** in **Host settings** or `osminiai host forget-logins <session>`.
- **When to use another tool:** When OSminiAI cannot do a job, use another tool and explain why. **Known problem on Linux ARM64 (1.9.16):** this download does not include OSminiAI's own browser or the VROOOM renderer. If Chromium or another compatible browser is already installed on the computer, OSminiAI uses that browser, so keep using OSminiAI's browser commands. Without VROOOM, the browser draws 3D graphics itself. Only if no compatible browser is available should you use another tool for browser work, and explain why. Keep following the existing safety, privacy, approval and cost rules.

This guide helps an AI assistant set up one AI workstation through OSminiAI. A person can also follow it. Follow the steps in order. **One free cloud key or one private AI model on this computer is enough to finish.** You do not need both. Add other parts only if the person needs them.

Running this guide again is safe. Check what already exists first and keep existing settings.

| Workstation part | What it is for |
| --- | --- |
| Your PC | OSminiAI runs agents. Ollama provides private chat and ComfyUI makes pictures. |
| Free cloud AI | Everyday chat and writing online, within free limits. |
| Cloud graphics card (Modal GPU) | Optional paid chat or picture to 3D. The owner approves each job separately. |
| Cloud server (Oracle) | Optional free online computer for selected agents while the PC is off. See the [setup guide](cpu-box/CLOUD-SERVER-GUIDE.md). |

## Steps only the person can do

Before starting, tell the person: **You make your own accounts, enter your own keys or payment card, and approve any cost.** Never create an account, enter a secret or card, or accept a cost for them. Do the other technical steps yourself, or give a chat-only user one instruction at a time. A key goes only into the private settings file, `.env`.

## Continue or add to a setup later

1. The person can paste the same setup message into the same or a different AI assistant.
2. Look for `workstation-progress.md` in the `free-ai-stack` folder. Read it if it exists, then check the actual computer with Steps 1 and 2. The actual checks take priority over saved notes.
3. Keep every working part. Ask whether to finish the remaining parts, add something, or repair something.
4. Save progress when the person agrees to a list, and after each part, in `workstation-progress.md`. Include only the general type of task (for example, private chat or making pictures), the chosen parts, each part's status (working, not set up, failed, or remaining), and the next step.
5. Never save keys, account details, personal information or private work in this file. If you can only chat, ask the person to keep your short summary.
6. The person may stop at any time. Give them the summary from Step 6 and tell them to paste the same setup message to continue.

## Explain it in plain words

Use these words when talking to the person:

- **You → your agent → the switchboard on this PC (router) → the AI you chose.** The switchboard sends each message to the AI the agent uses. An AI **model** is what writes the reply.
- **Free cloud AI:** online AI from Gemini, Groq, NVIDIA or OpenRouter. It is free within limits. These companies receive the messages and may save them or use them to train AI.
- **Private chat on this PC (Ollama):** Ollama runs AI on the person's own computer.
- **Images on this PC (ComfyUI):** ComfyUI makes images on the person's own computer.
- **API key:** a secret access code that lets the app use an online AI account.
- The file named `.env` in the `free-ai-stack` folder is the person's private settings file.

## Rules for every step

1. If you can run commands on the person's computer, do the work yourself. If you can only chat, first ask whether they use Windows, macOS or Linux. Then give one instruction at a time and wait until they say it is done.
2. Stop and let the person act only when they must create an account, create a key, enter a key, or agree to something that can cost money or to a large download.
3. Only the person makes accounts, enters a key or payment card, and approves costs. The person enters keys directly into .env. Never ask for a key in chat. Never open, print, copy, log, upload or screenshot .env unless the person is opening it themselves to enter a key.
4. Never send private, personal or adult work to any cloud service, including Modal, Kaggle, Colab and an online computer. That work stays on this computer: Ollama for chat and ComfyUI for images. Never add a cloud fallback to `local-private`.
5. Keep existing .env values and settings. Never delete the person's files. Ask before installing software for the whole computer or changing existing apps.
6. Before a large download, tell the person its size and ask. Check free disk space first.
7. Describe planned parts as unavailable. Do not tell the person they are ready.

## Step 1. Find the setup folder

1. Look in the current folder and its subfolder `free-ai-stack` for `AGENT-SETUP.md`. If it is already open, use it.
2. If you cannot find it, look in the person's usual download folders or ask where they installed OSminiAI. Do not search their whole computer.
3. If they do not have it, download the public ZIP from https://github.com/jblack541-sketch/osminiai/archive/refs/heads/main.zip into a new folder. Tell the person first and check the size if you can. The files are also listed at https://github.com/jblack541-sketch/osminiai/tree/main/free-ai-stack.
   - Windows PowerShell:
     ```powershell
     $dest = Join-Path $HOME "OSminiAI-Free-AI"
     if (-not (Test-Path $dest)) { New-Item -ItemType Directory -Path $dest | Out-Null; Invoke-WebRequest -Uri "https://github.com/jblack541-sketch/osminiai/archive/refs/heads/main.zip" -OutFile "$dest\osminiai.zip" -UseBasicParsing; Expand-Archive -LiteralPath "$dest\osminiai.zip" -DestinationPath $dest }
     Set-Location "$dest\osminiai-main\free-ai-stack"
     ```
   - macOS/Linux:
     ```bash
     dest="$HOME/OSminiAI-Free-AI"
     if [ ! -e "$dest" ]; then mkdir -p "$dest" && curl -fL "https://github.com/jblack541-sketch/osminiai/archive/refs/heads/main.zip" -o "$dest/osminiai.zip" && (unzip -q "$dest/osminiai.zip" -d "$dest" || python3 -m zipfile -e "$dest/osminiai.zip" "$dest"); fi
     cd "$dest/osminiai-main/free-ai-stack"
     ```
   - If the folder already exists, check whether it contains the setup files before changing it. If the download fails, ask the person to check their internet connection and try again.
4. Run all remaining commands **inside the free-ai-stack folder**. On Windows use PowerShell (open Start and search for PowerShell). If each tool opens a new terminal, change to this folder again first.

Expect: the folder contains `install.ps1`, `install.sh` and `AGENT-SETUP.md`. If it does not, you are in the wrong folder.

## Step 2. Check what is already installed

1. Run the command for this computer. It shows only whether settings and programs exist. It does not show keys.

Windows PowerShell:
```powershell
foreach ($f in '.env','.venv\Scripts\litellm.exe') { if (Test-Path $f) { "$f found" } else { "$f missing" } }
Get-Command py,python,uv,ollama,osminiai -ErrorAction SilentlyContinue | Select-Object Name
try { Invoke-WebRequest http://127.0.0.1:4000/health/liveliness -UseBasicParsing -TimeoutSec 3 | Select-Object StatusCode } catch { "Switchboard is off" }
try { (Invoke-RestMethod http://127.0.0.1:11434/api/tags -TimeoutSec 3).models | Select-Object name } catch { "Ollama is off" }
try { Invoke-WebRequest http://127.0.0.1:8188/system_stats -UseBasicParsing -TimeoutSec 3 | Select-Object StatusCode } catch { "ComfyUI is off (optional)" }
if (Test-Path workstation-progress.md) { Get-Content workstation-progress.md }
if ((Test-Path .venv\Scripts\python.exe) -and (Test-Path .env)) { .\.venv\Scripts\python.exe router\stack.py inspect }
```

macOS/Linux:
```bash
for f in .env .venv/bin/litellm; do if [ -f "$f" ]; then echo "$f found"; else echo "$f missing"; fi; done
for p in python3 uv ollama osminiai; do if command -v "$p" >/dev/null 2>&1; then echo "$p found"; else echo "$p missing"; fi; done
if curl -fs --max-time 3 http://127.0.0.1:4000/health/liveliness >/dev/null 2>&1; then echo "Switchboard is running"; else echo "Switchboard is off"; fi
if curl -fs --max-time 3 http://127.0.0.1:11434/api/tags >/dev/null 2>&1; then echo "Ollama is running"; ollama list 2>/dev/null || true; else echo "Ollama is off"; fi
if curl -fs --max-time 3 http://127.0.0.1:8188/system_stats >/dev/null 2>&1; then echo "ComfyUI is running"; else echo "ComfyUI is off (optional)"; fi
if [ -f workstation-progress.md ]; then cat workstation-progress.md; fi
if [ -x .venv/bin/python ] && [ -f .env ]; then .venv/bin/python router/stack.py inspect; fi
```

**Expected result:** on a first setup, .env and the installed software are missing. That is normal. Ollama being off is also fine if the person will use free cloud AI.

**If different:**
- If software is installed and a key or private model is already saved, complete **Choose what this workstation needs**, then go to Step 5 if their chosen chat is already set up. Keep existing settings.
- If the switchboard is already running but this folder has no settings, another copy may be using it. Do not stop it; ask the person which setup they want to use.
- If curl is missing on macOS/Linux, use the installer in Step 3; it also checks these programs.

## Choose what this workstation needs

1. Ask in everyday words: **"What would you like your computer to help you with? For example: answer questions, write things, keep private work on this PC, make pictures, turn pictures into 3D objects, or keep working while your PC is off."** Wait for the answer. If they already said what they want in this conversation, use that answer. When resuming, use the general task saved earlier and ask only whether they want to continue with it.
2. Ask whether any of that work is private, personal or adult. Keep such work only on their PC.

3. Check the computer's free disk space, memory (RAM) and graphics memory:
   - Windows PowerShell:
     ```powershell
     Get-PSDrive -PSProvider FileSystem | Select-Object Name,@{n='FreeGB';e={[math]::Round($_.Free/1GB,1)}}
     Get-CimInstance Win32_ComputerSystem | Select-Object @{n='RAM_GB';e={[math]::Round($_.TotalPhysicalMemory/1GB,1)}}
     if (Get-Command nvidia-smi -ErrorAction SilentlyContinue) { nvidia-smi --query-gpu=name,memory.total --format=csv } else { Get-CimInstance Win32_VideoController | Select-Object Name }
     ```
   - macOS:
     ```bash
     df -h "$HOME"
     sysctl -n hw.memsize
     system_profiler SPDisplaysDataType
     ```
     On a Mac, `hw.memsize` is memory in bytes; divide by 1,073,741,824 to get GB. Apple silicon shares memory between the computer and its graphics.
   - Linux:
     ```bash
     df -h "$HOME"
     free -h
     if command -v nvidia-smi >/dev/null 2>&1; then nvidia-smi --query-gpu=name,memory.total --format=csv; else echo "NVIDIA graphics memory not detected"; fi
     ```
   If models are stored somewhere else (the OLLAMA_MODELS setting), check that drive too. If you cannot read the graphics memory, say that it is unknown.

4. Recommend only the parts they need, in a short list. Explain why each one fits.
   - Everyday questions or writing, without downloading an AI model: one free cloud AI (Step 4A).
   - Private questions or work without internet: private chat on this PC (Step 4B).
   - An assistant that helps with tasks: start with one of the two chat choices, then create an agent in Step 7.
   - Making private pictures: ComfyUI on this PC (Step 8).
   - Heavy non-private jobs that this PC cannot handle: optional cloud graphics card (Step 8), with costs explained first.
   - Non-private work while the PC is off: optional cloud server (Step 8).
5. Wait until the person agrees to the list, then save the plan. Start with one chat choice. If everything they chose is planned and not available yet, say so and offer a working chat choice instead.
6. Set up **one part at a time**. Test it, save progress, and only then move to the next chosen part. If a part fails, try the recovery steps once. If it still fails, record it and ask whether to continue with another part.

## Step 3. Install the switchboard

1. If Python 3.10 or newer and uv are both missing, tell the person that Python is needed. With their agreement, help them install Python 3.13 or 3.12 from https://www.python.org/downloads/ (on Windows, tick "Add python.exe to PATH" if shown). Open a new terminal, return to the free-ai-stack folder and repeat Step 2.
2. Tell the person that the first install downloads the switchboard software and its supporting packages (about 800 MB of disk space once installed) into this folder, and make sure there is at least 2 GB of free disk space:
   - Windows: `Get-PSDrive -Name ((Get-Location).Drive.Name) | Select-Object @{n='FreeGB';e={[math]::Round($_.Free/1GB,1)}}`
   - macOS/Linux: `df -h .`
   - If there is less than 2 GB free, stop and ask the person to free some space.
3. Run the installer. The first run can take a few minutes:
   - Windows PowerShell: `powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1`
   - macOS/Linux: `bash install.sh`

**Expected result:** the output includes `Launcher ready` and `Next: follow AGENT-SETUP.md`. The installer creates .env and a private password for the switchboard without showing it. If .env already exists, it keeps its values.

**If different:**
- If Python cannot create a virtual environment on Linux, ask the person before installing the `python3-venv` package for their distribution, then run the installer again.
- If a download fails, check the internet connection and run the same installer again.
- If the installer says it copied instruction files nowhere, that only means OSminiAI's data folder was not found. Continue with setup.

4. Follow the chat choice the person agreed to: **Step 4A** for free cloud AI or **Step 4B** for private chat.

## Step 4A. Use one free cloud key

1. Suggest Groq, or let the person choose one service below. Do not ask for more than one.
2. Ask the person to open the official page, sign in or create an account themselves, and create an API key.

| Service | Official key page | Line to fill in .env |
| --- | --- | --- |
| Groq | https://console.groq.com/keys | GROQ_API_KEY= |
| Google Gemini | https://aistudio.google.com/apikey | GEMINI_API_KEY= |
| OpenRouter | https://openrouter.ai/settings/keys | OPENROUTER_API_KEY= |
| NVIDIA | https://build.nvidia.com/settings/api-keys | NVIDIA_NIM_API_KEY= |

3. Open .env in a text editor for the person:
   - Windows PowerShell: `notepad .\.env`
   - macOS: `open -e .env`
   - Linux desktop: `xdg-open .env`
   - Linux without a desktop: ask the person to run `nano .env` in their own terminal.
4. Tell the person: paste your key right after the `=` on the line for your service, save the file as `.env` and close the editor. Then say "done". Do not paste the key into chat. If they do paste a key into chat, tell them to delete that key on the service's website and create a new one.
5. Check that the key was saved, without showing it:
   - Windows PowerShell: `.\.venv\Scripts\python.exe router\stack.py inspect`
   - macOS/Linux: `.venv/bin/python router/stack.py inspect`

**Expected result:** the chosen service shows `key saved`. The other services show `not set up`, which is fine.

**If different:** ask the person to open the same file again and check that the key is on the correct line after `=`, and that the file was saved. Do not ask them to show you the file.

6. Go to **Step 5**.

## Step 4B. Use private chat on this PC

1. Use the hardware check from [Choose what this workstation needs](#choose-what-this-workstation-needs). Run it again if disk space or the computer has changed.

2. Check for Ollama: `ollama list` (same command on Windows, macOS and Linux).
   - If it lists models, use a downloaded chat model and go to point 4 below. Do not choose a model whose name contains `cloud` or `embed`.
   - If Ollama is not installed, tell the person that they need to install it from https://ollama.com/download and ask before installing. The installer size is shown by the download page. After installation, open Ollama and run the command again.
   - If Ollama is installed but does not answer, ask the person to open the Ollama app. They can also run `ollama serve` and leave that window open.
   - If the list is empty, continue to point 3.

3. Suggest one model only after checking point 1:
   - With at least `8 GB RAM` and `5 GB free disk space`: `llama3.2:3b`, download about `2.0 GB`.
   - With at least `4 GB RAM` and `3 GB free disk space`: `llama3.2:1b`, download about `1.3 GB`.
   - With less than that, suggest free cloud AI instead.
   - Ollama can run without a graphics card, but replies will be slower.
   - Wait for the person to say yes. Then run one of these (same on Windows, macOS and Linux):
     ```text
     ollama pull llama3.2:3b
     ```
     or
     ```text
     ollama pull llama3.2:1b
     ```
   - Run `ollama list` again. Expect the downloaded model in the list. If it is missing, check disk space and internet, then retry the same download.

4. If the model was downloaded before Step 3, the installer may already have selected it. To select a model now, replace `llama3.2:3b` with the exact name from `ollama list`:
   - Windows PowerShell: `.\.venv\Scripts\python.exe router\stack.py choose --model llama3.2:3b`
   - macOS/Linux: `.venv/bin/python router/stack.py choose --model llama3.2:3b`

**Expected result:** `Private chat model selected.`

**If different:** if the output says it kept an existing model, keep that model unless the person asks to change it. Otherwise run `ollama list` and check the spelling. The private address must stay `http://127.0.0.1:11434`.

5. Go to **Step 5**.

## Step 5. Start the switchboard and check chat

1. If the switchboard was already running and nothing changed, leave it running. If you changed .env while it was running, restart only the switchboard for this folder. In OSminiAI, the person can click **Start switchboard** in **Free AI Stack** when that button is shown.
2. Otherwise start it:
   - Windows PowerShell:
     ```powershell
     Start-Process -FilePath "powershell.exe" -WorkingDirectory (Get-Location) -ArgumentList '-NoProfile', '-NoExit', '-ExecutionPolicy', 'Bypass', '-Command', '.\router\start-local.ps1'
     ```
   - macOS/Linux:
     ```bash
     nohup bash router/start-local.sh > router.log 2>&1 < /dev/null &
     echo $! > router.pid
     ```
3. Wait about 10 to 30 seconds, then run the check:
   - Windows PowerShell: `powershell -NoProfile -ExecutionPolicy Bypass -File .\smoke-test.ps1`
   - macOS/Linux: `bash smoke-test.sh`

**Expected result:** `Switchboard: working`, and at least one chat line says `working`. Lines that say `not set up` are normal for options the person skipped.

**If different:**
- If the switchboard failed, wait 20 seconds and run the check again.
- If it still fails, on Windows look at the switchboard window. On macOS/Linux the `router.log` file may contain error details; do not paste raw logs into a shared chat. Run the installer from Step 3 again, fix the cause, and start the switchboard again.
- If a chat line says `failed`, follow the instruction printed on that line. Check the internet connection too. For a rejected key, the person creates a new key and enters it in .env themselves. Then restart the switchboard.
- To restart a switchboard that **you started** on macOS/Linux: `kill "$(cat router.pid)"`, wait a few seconds, then start it again.
- To restart one that **you started** on Windows: close that switchboard window, then start it again.
- Some AI assistants stop programs they started when their turn ends. Tell the person: if the switchboard is off later, open **Free AI Stack**, click **Refresh**, then click **Start switchboard**. If that button is missing, expand **Start the switchboard by hand** on the same page.
- If OSminiAI started it and you cannot close it, ask the person to close and reopen OSminiAI's switchboard. Never stop a program you cannot identify.
- If chat still fails, do not send private work to a cloud service as a workaround.

## Step 6. Report the result

1. Tell the person about each part, using one of these words:
   - **Working:** it answered a test.
   - **Not set up:** it was skipped. Say whether it is optional.
   - **Failed:** say what to do next.
2. Include the switchboard, free cloud AI, private chat, and, briefly, images and optional extras. Say which parts stay on this computer.

Example:
```text
Switchboard: working.
Free cloud AI (Groq): working. Messages go to Groq.
Private chat on this PC: not set up. Optional unless you want private chat.
Images on this PC (ComfyUI): not set up. Optional.
Cloud graphics card (Modal): not set up. Optional and can cost money.
Cloud server for when this PC is off: not set up. Optional; setup guide available.
```

## Step 7. Make a first agent and get a reply

1. Open OSminiAI. If it is closed, the person can open the OSminiAI app, or you can run `osminiai ui --no-open` and tell them the local address it prints (normally http://127.0.0.1:7777).
2. Help the person create an agent:
   - Click **Agents**, then **+ New Agent**.
   - Enter a name, for example `My assistant`.
   - Leave **Connect through** set to `Free AI Stack switchboard`.
   - For **AI model**, choose `Free cloud AI for quick answers` if a free cloud key works, or `Private chat on this PC` if they set up private chat.
   - Leave **What this agent can do** set to `Can only read`. Leave both sharing checkboxes unchecked.
   - Click **Save agent**.
3. If you are an AI that can run commands, and the person agrees, you may create and test the same agent yourself. These commands create a **Chat only** agent with sharing off, or reuse one created this way, and send it a greeting.
   - Private chat, Windows PowerShell: `.\.venv\Scripts\python.exe router\stack.py agent --private`
   - Private chat, macOS/Linux: `.venv/bin/python router/stack.py agent --private`
   - Free cloud, Windows PowerShell: `.\.venv\Scripts\python.exe router\stack.py agent`
   - Free cloud, macOS/Linux: `.venv/bin/python router/stack.py agent`
   - If OSminiAI uses a different port, add `--app-port` followed by that port number.
   - On success, save progress and continue with any remaining parts in Step 8. The manual steps above work with any assistant.
4. Send the agent this non-private message: `Say hello in one sentence.`
5. **Expected result:** the agent writes a greeting. Only say setup is finished after you or the person see a real reply.
6. **If the agent fails:**
   - If OSminiAI cannot find the setup or does not show **Start switchboard**, connect the existing folder without moving it. Ask the person first. Never replace an existing folder or link.
     - macOS/Linux, from the `free-ai-stack` folder: `if [ ! -e "$HOME/osminiai-free-stack" ] && [ ! -L "$HOME/osminiai-free-stack" ]; then ln -s "$PWD" "$HOME/osminiai-free-stack"; else echo "Another setup is already there"; fi`
     - Windows: OSminiAI looks for `free-ai-stack` inside its data folder, `free-ai-stack` beside the OSminiAI program, and `C:\AI\osminiai-free-stack`. With the person's agreement, create a directory junction from an unused one of these locations to the existing setup folder. If that fails, use the manual start commands.
     - Click **Refresh**. If **Start switchboard** appears, OSminiAI found the setup.
   - Run the check in Step 5 again.
   - If the local model does not support tools, edit the agent and set **What this agent can do** to `Chat only`.
7. If OSminiAI is not installed, get one reply directly from the switchboard:
   - Free cloud, Windows: `powershell -NoProfile -ExecutionPolicy Bypass -File .\smoke-test.ps1 -Reply fast`
   - Free cloud, macOS/Linux: `bash smoke-test.sh --reply fast`
   - Private chat, Windows: `powershell -NoProfile -ExecutionPolicy Bypass -File .\smoke-test.ps1 -Reply local-private`
   - Private chat, macOS/Linux: `bash smoke-test.sh --reply local-private`

   Expect a line starting with `Reply:`. Tell the person this reply came directly from the switchboard and that they can create an agent after installing OSminiAI.

## Step 8. Add the other parts the person chose

1. Continue with the remaining parts the person chose, one at a time. If all chosen parts are done, ask once whether they want anything else. Stop if they say no.
2. **Another free cloud service:** repeat Step 4A with a different service, then restart the switchboard and run the check in Step 5. It can take over if the first service fails or reaches its limit.
3. **Private chat or free cloud AI:** if they chose the other one, follow Step 4A or 4B, restart the switchboard and run Step 5.
4. **Images on this PC:** if ComfyUI is already installed, ask the person to open it. If it is missing, check the hardware results and ask before installing it from https://comfy.org/download. Tell the person the download size shown there. Ask separately before downloading any image model and state its size.
   - Check it with the ComfyUI command in Step 2. Expect `ComfyUI is running` on macOS/Linux or status 200 on Windows.
   - Ask the person to make one test picture using a local model. This part is working only after a picture is created. If it fails, look at ComfyUI's own error message with the person and check that the model is downloaded.
   - Save progress before moving on.
5. **Cloud server for when the PC is off:** only if the person wants it.
   <!-- workstation-slot: cloud-server -->
   - Use **Copy cloud server setup message** and follow [cpu-box/CLOUD-SERVER-GUIDE.md](cpu-box/CLOUD-SERVER-GUIDE.md). The owner creates the account and server after checking free limits. Move only selected agents and ask separately before copying cloud keys. Never print keys. Verify with the guide's test and status commands before marking it working.
   - There is a separate [manual guide](cpu-box/README.md) for experienced users. Do not start it automatically. The person must create any account and approve any possible cost themselves. Never put private work on this server.
6. **Cloud graphics card (Modal GPU):** only if the person chose it and clearly agrees.
   - **Before any Modal step**, tell them: Modal requires a [payment method](https://modal.com/docs/guide/gpu) to use its graphics cards. The Starter plan costs $0 per month and includes $30 of credit each month. Anything above that is billed by the second, including time to start up and about one or two minutes after the last request. They can [check current prices](https://modal.com/pricing).
   - Wait for a clear yes. Then install Modal's software:
     - Windows PowerShell: `.\.venv\Scripts\python.exe -m pip install modal`
     - macOS/Linux: `.venv/bin/python -m pip install modal`
     - If pip is missing because uv created the folder, use `uv pip install --python .venv/Scripts/python.exe modal` on Windows or `uv pip install --python .venv/bin/python modal` on macOS/Linux.
   - Expect the install to report success. If it fails, check the internet connection and retry with the person's agreement.
   - Follow [modal/README.md](modal/README.md) for sign-in. The switchboard has no Modal route. Never deploy an always-on app, run a paid test or approve a job yourself. Keep private work local.
   - In **OSminiAI > Free AI Stack > Cloud GPU jobs**, the owner picks chat or a picture for Pixal3D, selects **Show cost and time**, reviews what leaves the PC, credit and monthly limit, then approves just that job or declines. Check the result and shutdown status. Treat live chat and 3D as untested until individually verified; setup alone proves neither.
7. After each added part, save progress. In the final summary, list every workstation part, including parts that are planned or skipped.

### Help the owner use Agents

- Describe the job in Agents and choose **Recommend a model**. Answer the privacy question; use local AI when unsure. A recommendation does not save changes. Before optional comparisons, review instructions, destinations and request count with the owner and use a made-up sample. Select the model and save.
- An in-app agent can use `agent_propose` with a name, description, instructions and optional configured model. The owner reviews it in Agents and approves or denies it. Approval creates a read-only agent without schedules.
- Use **Save / send** on a message, file or output, or `offer_file` to offer a workspace path or text. The owner can save to the workspace, download to the browser or desktop app's Downloads folder, or review and confirm Send to an agent, Team chat or a paired device. Devices use Team chat. Warn once about sensitive files; never print keys or confirm for the owner.
