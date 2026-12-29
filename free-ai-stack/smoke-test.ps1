# Check the free-stack router and each lane. Never prints keys or tokens.
# Usage (from the kit folder):
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\smoke-test.ps1
$ErrorActionPreference = "Continue"
$KitRoot = $PSScriptRoot
$EnvFile = Join-Path $KitRoot ".env"

if (-not (Test-Path $EnvFile)) {
    Write-Host "FAIL  .env is missing. Run install.ps1 first."
    exit 1
}

function Read-EnvMap {
    $map = @{}
    foreach ($raw in [IO.File]::ReadAllLines($EnvFile)) {
        $line = $raw.Trim()
        if ($line -and -not $line.StartsWith("#") -and $line.Contains("=")) {
            $name, $value = $line.Split("=", 2)
            $map[$name.Trim()] = $value.Trim()
        }
    }
    return $map
}

$map = Read-EnvMap
$master = ""
if ($map.ContainsKey("LITELLM_MASTER_KEY")) { $master = $map["LITELLM_MASTER_KEY"] }
$port = "4000"
if ($map.ContainsKey("LITELLM_PORT") -and $map["LITELLM_PORT"]) { $port = $map["LITELLM_PORT"] }
$base = "http://127.0.0.1:$port"

if (-not $master -or $master -eq "change-me-to-a-long-random-string") {
    Write-Host "FAIL  LITELLM_MASTER_KEY is not set in .env. Run install.ps1 first."
    exit 1
}

function Test-Configured([string]$Key) {
    return ($map.ContainsKey($Key) -and [string]$map[$Key])
}

function Protect-Text([string]$Text) {
    if (-not $Text) { return "" }
    $clean = $Text.Replace($master, "[redacted]")
    $clean = $clean -replace "\s+", " "
    if ($clean.Length -gt 180) { $clean = $clean.Substring(0, 180) }
    return $clean
}

function Test-Health {
    try {
        $r = Invoke-WebRequest -Uri "$base/health/liveliness" -UseBasicParsing -TimeoutSec 5
        return ($r.StatusCode -eq 200)
    } catch { return $false }
}

function Test-Ollama {
    $ollama = "http://127.0.0.1:11434"
    if ($map.ContainsKey("OLLAMA_API_BASE") -and $map["OLLAMA_API_BASE"]) { $ollama = $map["OLLAMA_API_BASE"] }
    try {
        $r = Invoke-WebRequest -Uri ($ollama.TrimEnd("/") + "/api/tags") -UseBasicParsing -TimeoutSec 3
        return ($r.StatusCode -eq 200)
    } catch { return $false }
}

function Invoke-Lane([string]$Model, [int]$TimeoutSec) {
    $payload = @{
        model = $Model
        messages = @(@{ role = "user"; content = "Reply with the single word OK." })
        max_tokens = 16
    } | ConvertTo-Json -Depth 5 -Compress
    try {
        $r = Invoke-WebRequest -Uri "$base/v1/chat/completions" -Method Post -UseBasicParsing -TimeoutSec $TimeoutSec -Headers @{ Authorization = "Bearer $master" } -ContentType "application/json" -Body $payload
        $data = $r.Content | ConvertFrom-Json
        if ($data.choices -and @($data.choices).Count -gt 0) {
            return @{ Ok = $true; Reason = "" }
        }
        return @{ Ok = $false; Reason = "no choices in response" }
    } catch {
        $reason = $_.Exception.Message
        try {
            $stream = $_.Exception.Response.GetResponseStream()
            if ($stream) {
                $reader = New-Object IO.StreamReader($stream)
                $body = $reader.ReadToEnd()
                if ($body) { $reason = $body }
            }
        } catch { }
        return @{ Ok = $false; Reason = (Protect-Text $reason) }
    }
}

$script:passes = 0
$script:skips = 0
$script:fails = 0

function Write-Lane([string]$Status, [string]$Lane, [string]$Note) {
    if ($Note) { Write-Host ("{0,-5} {1}  ({2})" -f $Status, $Lane, $Note) }
    else { Write-Host ("{0,-5} {1}" -f $Status, $Lane) }
    switch ($Status) {
        "PASS" { $script:passes++ }
        "SKIP" { $script:skips++ }
        "FAIL" { $script:fails++ }
    }
}

function Test-Lane([string]$Lane, [bool]$Ready, [string]$Why, [int]$TimeoutSec = 90) {
    if (-not $Ready) { Write-Lane "SKIP" $Lane $Why; return }
    if (-not $script:routerUp) { Write-Lane "FAIL" $Lane "router is not running"; return }
    $result = Invoke-Lane $Lane $TimeoutSec
    if ($result.Ok) { Write-Lane "PASS" $Lane "" }
    else { Write-Lane "FAIL" $Lane $result.Reason }
}

Write-Host "Free AI Stack smoke test on $base"
$script:routerUp = Test-Health
if ($script:routerUp) {
    Write-Host "PASS  router /health/liveliness"
} else {
    Write-Host "FAIL  router /health/liveliness (is the router running? start-router.bat)"
}

$model = ""
if ($map.ContainsKey("LOCAL_OLLAMA_MODEL")) { $model = $map["LOCAL_OLLAMA_MODEL"] }
if (-not $model -or $model -eq "your-local-chat-model") {
    Test-Lane "local-private" $false "LOCAL_OLLAMA_MODEL is not set"
} elseif (-not (Test-Ollama)) {
    Test-Lane "local-private" $false "Ollama is not running"
} else {
    Test-Lane "local-private" $true ""
}

if (Test-Configured "GROQ_API_KEY") { Test-Lane "groq-gpt-oss-120b" $true "" } else { Test-Lane "groq-gpt-oss-120b" $false "GROQ_API_KEY is empty" }
if (Test-Configured "GEMINI_API_KEY") { Test-Lane "gemini-hydrogen" $true "" } else { Test-Lane "gemini-hydrogen" $false "GEMINI_API_KEY is empty" }
if (Test-Configured "NVIDIA_NIM_API_KEY") { Test-Lane "nim-kimi" $true "" } else { Test-Lane "nim-kimi" $false "NVIDIA_NIM_API_KEY is empty" }
if (Test-Configured "OPENROUTER_API_KEY") { Test-Lane "openrouter-intellect" $true "" } else { Test-Lane "openrouter-intellect" $false "OPENROUTER_API_KEY is empty" }

$anyCloud = (Test-Configured "GROQ_API_KEY") -or (Test-Configured "GEMINI_API_KEY") -or (Test-Configured "NVIDIA_NIM_API_KEY") -or (Test-Configured "OPENROUTER_API_KEY")
Test-Lane "reasoning" $anyCloud "no free API key is set"
Test-Lane "fast" $anyCloud "no free API key is set"

# Never send a test request to cloud-burst: a request to a Modal address starts a rented GPU.
# Cloud GPU jobs run only when the owner approves one in OSminiAI > Free AI Stack > Cloud GPU jobs.
Test-Lane "cloud-burst" $false "not tested on purpose: a test request would start a rented GPU"

Write-Host ""
Write-Host "Summary: $script:passes PASS, $script:skips SKIP, $script:fails FAIL"
if (-not $script:routerUp -or $script:fails -gt 0) { exit 1 }
exit 0
