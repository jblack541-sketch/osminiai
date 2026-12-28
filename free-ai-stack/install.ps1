# OSminiAI Free AI Stack - one-command, zero-secrets bootstrap for Windows.
# Safe to run more than once. Never prints keys or tokens.
#
# Usage (from the kit folder):
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -SkillsDir "C:\path\to\.osminiai\skills"
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -NoSkills
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -SkipPackages
[CmdletBinding()]
param(
    [string]$SkillsDir = "",
    [switch]$NoSkills,
    [switch]$SkipPackages
)

$ErrorActionPreference = "Stop"
$KitRoot = $PSScriptRoot
$EnvFile = Join-Path $KitRoot ".env"
$Example = Join-Path $KitRoot ".env.example"
$Venv = Join-Path $KitRoot ".venv"
$VenvPython = Join-Path $Venv "Scripts\python.exe"

function Say([string]$Message) { Write-Host $Message }

function Read-EnvMap {
    $map = @{}
    if (Test-Path $EnvFile) {
        foreach ($raw in [IO.File]::ReadAllLines($EnvFile)) {
            $line = $raw.Trim()
            if ($line -and -not $line.StartsWith("#") -and $line.Contains("=")) {
                $name, $value = $line.Split("=", 2)
                $map[$name.Trim()] = $value.Trim()
            }
        }
    }
    return $map
}

function Set-EnvValue([string]$Key, [string]$Value) {
    $lines = @()
    if (Test-Path $EnvFile) { $lines = [IO.File]::ReadAllLines($EnvFile) }
    $done = $false
    $out = New-Object System.Collections.Generic.List[string]
    foreach ($raw in $lines) {
        $line = $raw.TrimEnd("`r")
        if ($line -match ("^\s*" + [regex]::Escape($Key) + "=")) {
            if (-not $done) { $out.Add("$Key=$Value"); $done = $true }
            continue
        }
        $out.Add($line)
    }
    if (-not $done) { $out.Add("$Key=$Value") }
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($EnvFile, (($out -join "`n") + "`n"), $utf8)
}

function New-RandomToken {
    $bytes = New-Object byte[] 32
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    try { $rng.GetBytes($bytes) } finally { $rng.Dispose() }
    return ([Convert]::ToBase64String($bytes).TrimEnd("=") -replace "\+", "-" -replace "/", "_")
}

function Test-PythonVersion([string]$Exe, [string[]]$Prefix, [string]$Mode) {
    $code = if ($Mode -eq "preferred") {
        "import sys; v=sys.version_info; raise SystemExit(0 if (v[0], v[1]) in ((3, 12), (3, 13)) else 1)"
    } else {
        "import sys; raise SystemExit(0 if sys.version_info >= (3, 10) else 1)"
    }
    try {
        & $Exe @Prefix -c $code *> $null
        return ($LASTEXITCODE -eq 0)
    } catch { return $false }
}

function Get-HttpBody([string]$Url) {
    try {
        $resp = Invoke-WebRequest -Uri $Url -UseBasicParsing -TimeoutSec 3
        return [string]$resp.Content
    } catch { return $null }
}

# ---------------------------------------------------------------- Python
$pyExe = $null
$pyPrefix = @()
$pyKind = ""
$candidates = @(
    @{ Exe = "py"; Prefix = @("-3.13") },
    @{ Exe = "py"; Prefix = @("-3.12") },
    @{ Exe = "python"; Prefix = @() },
    @{ Exe = "python3"; Prefix = @() }
)
foreach ($c in $candidates) {
    if (Get-Command $c.Exe -ErrorAction SilentlyContinue) {
        if (Test-PythonVersion $c.Exe $c.Prefix "preferred") {
            $pyExe = $c.Exe; $pyPrefix = $c.Prefix; $pyKind = "system"; break
        }
    }
}
$uv = Get-Command uv -ErrorAction SilentlyContinue
if (-not $pyExe -and $uv) {
    $pyKind = "uv"
    Say "No Python 3.12/3.13 found. Using uv to provide Python 3.12 for the kit's .venv."
}
if (-not $pyExe -and -not $uv) {
    foreach ($c in $candidates) {
        if (Get-Command $c.Exe -ErrorAction SilentlyContinue) {
            if (Test-PythonVersion $c.Exe $c.Prefix "fallback") {
                $pyExe = $c.Exe; $pyPrefix = $c.Prefix; $pyKind = "fallback"
                Say "Warning: Python 3.12 or 3.13 was not found. Using another Python 3.10+."
                break
            }
        }
    }
}
if (-not $pyExe -and $pyKind -ne "uv") {
    Say "Python 3.12 or 3.13 (or uv) is required. Install one, then run this script again."
    Say "  Python: https://www.python.org/downloads/"
    Say "  uv:     https://docs.astral.sh/uv/getting-started/installation/"
    exit 1
}

# ---------------------------------------------------------------- packages
if (-not $SkipPackages) {
    if (-not (Test-Path $VenvPython)) {
        Say "Creating .venv ..."
        if ($pyKind -eq "uv") {
            & uv venv --python 3.12 $Venv | Out-Null
        } else {
            & $pyExe @pyPrefix -m venv $Venv
        }
        if (-not (Test-Path $VenvPython)) { throw "Could not create .venv" }
    }
    $haveLitellm = Test-Path (Join-Path $Venv "Scripts\litellm.exe")
    & $VenvPython -c "import litellm, modal" *> $null
    $haveImports = ($LASTEXITCODE -eq 0)
    if ($haveLitellm -and $haveImports) {
        Say "LiteLLM and the Modal CLI are already installed in .venv."
    } else {
        Say "Installing litellm[proxy] and modal into .venv (this can take a few minutes) ..."
        if ($uv) {
            & uv pip install --python $VenvPython "litellm[proxy]" modal | Out-Null
        } else {
            & $VenvPython -m pip install --upgrade pip | Out-Null
            & $VenvPython -m pip install "litellm[proxy]" modal | Out-Null
        }
        if ($LASTEXITCODE -ne 0) { throw "Package install failed" }
        Say "Packages installed."
    }
}

# ---------------------------------------------------------------- .env
if (-not (Test-Path $EnvFile)) {
    Copy-Item $Example $EnvFile
    Say "Created .env from .env.example."
} else {
    Say ".env already exists. Existing values are kept."
}

$map = Read-EnvMap
$master = ""
if ($map.ContainsKey("LITELLM_MASTER_KEY")) { $master = $map["LITELLM_MASTER_KEY"] }
if (-not $master -or $master -eq "change-me-to-a-long-random-string") {
    Set-EnvValue "LITELLM_MASTER_KEY" (New-RandomToken)
    Say "Generated a random LITELLM_MASTER_KEY in .env (not shown)."
} else {
    Say "LITELLM_MASTER_KEY is already set (not shown)."
}

# ---------------------------------------------------------------- local services
$map = Read-EnvMap
$ollamaBase = "http://127.0.0.1:11434"
if ($map.ContainsKey("OLLAMA_API_BASE") -and $map["OLLAMA_API_BASE"]) { $ollamaBase = $map["OLLAMA_API_BASE"] }
$currentModel = ""
if ($map.ContainsKey("LOCAL_OLLAMA_MODEL")) { $currentModel = $map["LOCAL_OLLAMA_MODEL"] }

$tags = Get-HttpBody ($ollamaBase.TrimEnd("/") + "/api/tags")
if ($null -ne $tags) {
    $names = @()
    try {
        $parsed = $tags | ConvertFrom-Json
        foreach ($m in @($parsed.models)) { if ($m.name) { $names += [string]$m.name } }
    } catch { }
    if ($names.Count -gt 0) {
        Say "Ollama is running. Installed models:"
        foreach ($n in $names) { Say "  - $n" }
        if (-not $currentModel -or $currentModel -eq "your-local-chat-model") {
            $pick = $names | Where-Object { $_ -notmatch "embed" } | Select-Object -First 1
            if (-not $pick) { $pick = $names[0] }
            Set-EnvValue "LOCAL_OLLAMA_MODEL" $pick
            Say "Set LOCAL_OLLAMA_MODEL=$pick in .env."
        } else {
            Say "LOCAL_OLLAMA_MODEL is already set to $currentModel. Kept."
        }
    } else {
        Say "Ollama is running but has no models. Pull one, for example: ollama pull llama3.2"
    }
} else {
    Say "Ollama was not reachable at $ollamaBase. The local-private lane needs Ollama running."
}

$map = Read-EnvMap
$comfy = "http://127.0.0.1:8188"
if ($map.ContainsKey("COMFYUI_URL") -and $map["COMFYUI_URL"]) { $comfy = $map["COMFYUI_URL"] }
if ($null -ne (Get-HttpBody ($comfy.TrimEnd("/") + "/system_stats"))) {
    Say "ComfyUI is running at $comfy."
} else {
    Say "ComfyUI was not reachable at $comfy (optional; only needed for local images)."
}

# ---------------------------------------------------------------- skills
function Find-SkillsDir {
    if ($SkillsDir) { return $SkillsDir }
    if ($env:OSMINIAI_HOME) { return (Join-Path $env:OSMINIAI_HOME "skills") }
    $profile = $env:USERPROFILE
    $candidates = @(
        (Join-Path $profile "OSminiAI\.osminiai\skills"),
        (Join-Path $profile ".osminiai\skills"),
        (Join-Path (Get-Location) ".osminiai\skills")
    )
    foreach ($c in $candidates) {
        $parent = Split-Path -Parent $c
        if ((Test-Path $c) -or (Test-Path $parent)) { return $c }
    }
    if (Test-Path (Join-Path $profile "OSminiAI")) {
        return (Join-Path $profile "OSminiAI\.osminiai\skills")
    }
    return ""
}

if (-not $NoSkills) {
    $target = Find-SkillsDir
    if (-not $target) {
        Say "Could not find an OSminiAI data folder. Skills were not installed."
        Say "Run again with -SkillsDir <path-to-.osminiai\skills> if you use OSminiAI."
    } else {
        New-Item -ItemType Directory -Force -Path $target | Out-Null
        foreach ($name in @("free-stack", "setup-free-stack")) {
            $src = $null
            foreach ($cand in @(
                (Join-Path $KitRoot "skills\$name.json"),
                (Join-Path $KitRoot "osminiai-skill\$name.json"),
                (Join-Path $KitRoot "osminiai-skill\$name\$name.json")
            )) {
                if (Test-Path $cand) { $src = $cand; break }
            }
            if ($src) {
                Copy-Item $src (Join-Path $target "$name.json") -Force
                Say "Installed skill $name.json into $target"
            } else {
                Say "Skill file $name.json was not found in the kit."
            }
        }
    }
}

# ---------------------------------------------------------------- launcher
$launcher = Join-Path $KitRoot "start-router.bat"
if (-not (Test-Path $launcher)) {
    $bat = @"
@echo off
rem One-click launcher for the OSminiAI free-stack router (LiteLLM) on 127.0.0.1:4000
rem Double-click this file. Close the window or press Ctrl+C to stop the router.
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0router\start-local.ps1"
if errorlevel 1 pause
"@
    $ascii = New-Object System.Text.UTF8Encoding($false)
    [IO.File]::WriteAllText($launcher, ($bat -replace "`n", "`r`n"), $ascii)
}
Say "Launcher ready: start-router.bat"

Say ""
Say "Bootstrap finished. Next: add free API keys to .env (see AGENT-SETUP.md, step 2),"
Say "then start the router with start-router.bat"
Say "and check every lane with:  powershell -NoProfile -ExecutionPolicy Bypass -File .\smoke-test.ps1"
