param([string]$Bin, [string]$Out)
$ErrorActionPreference = "Continue"
# Real Windows startup task and a two-node send/pull on a Windows runner.
#   test-server-windows.ps1 <osminiai.exe> <out dir>
$Bin = (Resolve-Path $Bin).Path
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$fail = 0
function Pass($m) { Write-Output "[PASS] $m" }
function Bad($m) { Write-Output "[FAIL] $m"; $script:fail = 1 }
$env:OSMINIAI_HOME = Join-Path $Out "homeA"

Write-Output "== startup task"
& $Bin servers setup --yes --port 7792 --json *> (Join-Path $Out "setup.json")
Get-Content (Join-Path $Out "setup.json")
$q = schtasks /Query /TN "OSminiAI Server" /V /FO LIST 2>&1 | Out-String
$q | Set-Content (Join-Path $Out "schtasks.txt")
if ($q -match "OSminiAI Server") { Pass "startup task 'OSminiAI Server' exists" } else { Bad "startup task missing"; $q }
$startup = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Startup\OSminiAI Server.cmd"
if (Test-Path $startup) { Pass "Startup folder fallback file exists" }
$ok = $false
for ($i = 0; $i -lt 40; $i++) { try { Invoke-WebRequest -UseBasicParsing http://127.0.0.1:7792/health | Out-Null; $ok = $true; break } catch { Start-Sleep 1 } }
if ($ok) { Pass "server started by the startup task answers on port 7792" } else { Bad "server not answering on 7792" }
$agents = Join-Path $env:USERPROFILE "AGENTS.md"
if ((Test-Path $agents) -and ((Get-Content $agents -Raw) -match "Use OSminiAI first")) { Pass "setup wrote AGENTS.md in the user folder" } else { Bad "AGENTS.md missing" }

Write-Output "== two nodes on Windows"
$homeB = Join-Path $Out "homeB"
New-Item -ItemType Directory -Force -Path $homeB | Out-Null
[IO.File]::WriteAllText((Join-Path $homeB 'companion.json'), '{"remote_enabled": true, "remote_port": 7439}')
$env:OSMINIAI_FEED_BIND = "127.0.0.1"
& $Bin --home $homeB servers link-code --json *> (Join-Path $Out "b-link.json")
$pb = Start-Process -FilePath $Bin -ArgumentList @("--home", $homeB, "--no-mini", "--no-update-check", "ui", "--port", "7793") -PassThru -WindowStyle Hidden
Start-Sleep 8
& $Bin --home $env:OSMINIAI_HOME servers link-code --json *> (Join-Path $Out "a-link.json")
$codeB = Join-Path $homeB "servers\link-code.txt"
& $Bin --home $env:OSMINIAI_HOME servers add --name node-b --code-file $codeB --url http://127.0.0.1:7439 --json *> (Join-Path $Out "add.json")
Get-Content (Join-Path $Out "add.json")
if ((Get-Content (Join-Path $Out "add.json") -Raw) -match '"ok": true') { Pass "node A connected to node B with its link code" } else { Bad "pairing failed" }
$src = Join-Path $env:OSMINIAI_HOME "agents\demo"
New-Item -ItemType Directory -Force -Path $src | Out-Null
Set-Content -Path (Join-Path $src "small.txt") -Value "hello from windows"
$bytes = New-Object byte[] 20000000; (New-Object Random 7).NextBytes($bytes); [IO.File]::WriteAllBytes((Join-Path $src "big.bin"), $bytes)
& $Bin --home $env:OSMINIAI_HOME servers send --to node-b --from agents/demo --dest received/demo --stop-after-bytes 6000000 --json *> (Join-Path $Out "send1.txt")
& $Bin --home $env:OSMINIAI_HOME servers send --to node-b --from agents/demo --dest received/demo --json *> (Join-Path $Out "send2.txt")
Get-Content (Join-Path $Out "send1.txt"); Get-Content (Join-Path $Out "send2.txt")
if ((Get-Content (Join-Path $Out "send2.txt") -Raw) -match '"resumed_bytes": [1-9]') { Pass "interrupted send resumed" } else { Bad "send did not resume" }
$a = (Get-FileHash (Join-Path $src "big.bin")).Hash
$dst = Join-Path $homeB "received\demo\big.bin"
if ((Test-Path $dst) -and ((Get-FileHash $dst).Hash -eq $a)) { Pass "20 MB file on node B matches SHA-256" } else { Bad "checksum mismatch after send" }
& $Bin --home $env:OSMINIAI_HOME servers pull --from node-b --path received/demo --dest pulled --json *> (Join-Path $Out "pull.txt")
Get-Content (Join-Path $Out "pull.txt")
$pulled = Get-ChildItem -Recurse -Path (Join-Path $env:OSMINIAI_HOME "pulled") -Filter big.bin -ErrorAction SilentlyContinue | Select-Object -First 1
if ($pulled -and ((Get-FileHash $pulled.FullName).Hash -eq $a)) { Pass "pull back matches SHA-256" } else { Bad "pull checksum" }
& $Bin --home $env:OSMINIAI_HOME servers backup --from node-b --json *> (Join-Path $Out "backup.txt")
if ((Get-Content (Join-Path $Out "backup.txt") -Raw) -match '"ok": true') { Pass "backup of node B to node A" } else { Bad "backup"; Get-Content (Join-Path $Out "backup.txt") }

Stop-Process -Id $pb.Id -Force -ErrorAction SilentlyContinue
& $Bin servers remove-setup --yes --json *> (Join-Path $Out "remove.json")
Get-Content (Join-Path $Out "remove.json")
$q2 = schtasks /Query /TN "OSminiAI Server" 2>&1 | Out-String
if ($q2 -match "OSminiAI Server" -and $q2 -notmatch "cannot find|ERROR") { Bad "startup task still present after remove-setup" } else { Pass "remove-setup removed the startup task" }
# Stop every server this test started so no file in the output folder stays locked
# (artifact upload failed with EBUSY while a server still held its files open).
Get-Process -Name osminiai -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Bin } | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 2
Write-Output "RESULT fail=$fail"
exit $fail
