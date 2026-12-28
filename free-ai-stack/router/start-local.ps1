# Start the free-stack router locally on Windows.
# Usage (from the kit root):  .\router\start-local.ps1
# Uses Docker if it is installed and running; otherwise a local Python virtual environment.
$ErrorActionPreference = "Stop"
$KitRoot = Split-Path -Parent $PSScriptRoot
$EnvFile = Join-Path $KitRoot ".env"
$Config = Join-Path $PSScriptRoot "litellm_config.yaml"

if (-not (Test-Path $EnvFile)) {
    Copy-Item (Join-Path $KitRoot ".env.example") $EnvFile
    Write-Host "Created .env from .env.example. Open .env, add your keys, then run this script again."
    exit 1
}

# Load .env into this process only. Values are never printed.
Get-Content $EnvFile | ForEach-Object {
    $line = $_.Trim()
    if ($line -and -not $line.StartsWith("#") -and $line.Contains("=")) {
        $name, $value = $line.Split("=", 2)
        [Environment]::SetEnvironmentVariable($name.Trim(), $value.Trim(), "Process")
    }
}
if (-not $env:LITELLM_MASTER_KEY -or $env:LITELLM_MASTER_KEY -eq "change-me-to-a-long-random-string") {
    Write-Host "Set LITELLM_MASTER_KEY in .env to a long random string first."
    exit 1
}
$port = if ($env:LITELLM_PORT) { $env:LITELLM_PORT } else { "4000" }

# Apply LOCAL_OLLAMA_MODEL to a runtime copy of the config (the original file is not edited).
$runtimeConfig = Join-Path $PSScriptRoot ".litellm_config.runtime.yaml"
$yaml = Get-Content $Config -Raw
if ($env:LOCAL_OLLAMA_MODEL) { $yaml = $yaml.Replace("ollama_chat/your-local-chat-model", "ollama_chat/$($env:LOCAL_OLLAMA_MODEL)") }
[IO.File]::WriteAllText($runtimeConfig, $yaml, (New-Object System.Text.UTF8Encoding($false)))

$docker = Get-Command docker -ErrorAction SilentlyContinue
$dockerOk = $false
if ($docker) {
    docker info *> $null
    if ($LASTEXITCODE -eq 0) { $dockerOk = $true }
}

if ($dockerOk) {
    Write-Host "Starting router with Docker on http://127.0.0.1:$port/v1 ..."
    $env:LITELLM_CONFIG_FILE = "./.litellm_config.runtime.yaml"
    docker compose --env-file $EnvFile -f (Join-Path $PSScriptRoot "docker-compose.yml") up -d
} else {
    $venv = Join-Path $KitRoot ".venv"
    if (-not (Test-Path $venv)) {
        Write-Host "Creating Python environment and installing litellm[proxy] ..."
        python -m venv $venv
        & (Join-Path $venv "Scripts\python.exe") -m pip install --upgrade pip | Out-Null
        & (Join-Path $venv "Scripts\python.exe") -m pip install "litellm[proxy]" | Out-Null
    }
    Write-Host "Starting router on http://127.0.0.1:$port/v1 ... (Ctrl+C to stop)"
    & (Join-Path $venv "Scripts\litellm.exe") --config $runtimeConfig --host 127.0.0.1 --port $port
}
