$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
if ((Test-Path .venv\Scripts\litellm.exe) -and (Test-Path .venv\Scripts\python.exe)) {
    & .\.venv\Scripts\python.exe router\stack.py start
} elseif (Get-Command docker -ErrorAction SilentlyContinue) {
    docker compose --env-file .env -f router/docker-compose.yml up -d --force-recreate
} else {
    Write-Host 'Run install.ps1 first. See AGENT-SETUP.md.'
    exit 1
}
exit $LASTEXITCODE
