# Build and package the OSminiAI Windows x86_64 release archive.
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

$VersionLine = Select-String -Path "Cargo.toml" -Pattern '^version = "(.*)"' | Select-Object -First 1
if (-not $VersionLine) {
    throw "could not read package version from Cargo.toml"
}
$Version = $VersionLine.Matches[0].Groups[1].Value

$Dist = Join-Path $Root "dist\releases"
$Stage = Join-Path $Root "dist\stage"
$Releases = Join-Path $Root "releases"
New-Item -ItemType Directory -Force -Path $Dist, $Stage, $Releases | Out-Null

foreach ($Required in @("README.md", "BENCHMARKS.md", "LICENSE", "COMMERCIAL-LICENSE.md", "THIRD_PARTY_NOTICES", "adapters.json", "docs\agent-automation.md", "skills\uncapped-fps.json", "skills\page-snapshot.json", "skills\blender-preview.json", "skills\free-stack.json", "skills\setup-free-stack.json", "free-ai-stack\AGENT-SETUP.md", "free-ai-stack\install.ps1", "free-ai-stack\router\litellm_config.yaml")) {
    if (-not (Test-Path (Join-Path $Root $Required))) {
        throw "missing required release file: $Required"
    }
}

# Our own Windows release builds use sccache when it is installed.
# End users do not need sccache: if it is missing, or OSMINIAI_NO_SCCACHE=1, the build runs normally.
# sccache refuses incremental compilation, so turn incremental off only while sccache is wrapping rustc.
$Sccache = $null
if ($env:OSMINIAI_NO_SCCACHE -ne "1") {
    if ($env:OSMINIAI_SCCACHE -and (Test-Path -LiteralPath $env:OSMINIAI_SCCACHE)) {
        $Sccache = $env:OSMINIAI_SCCACHE
    } else {
        $FoundSccache = Get-Command sccache -ErrorAction SilentlyContinue
        if ($FoundSccache) { $Sccache = $FoundSccache.Source }
    }
}
$PrevWrapper = $env:RUSTC_WRAPPER
$PrevIncremental = $env:CARGO_INCREMENTAL
if ($Sccache) {
    $env:RUSTC_WRAPPER = $Sccache
    $env:CARGO_INCREMENTAL = "0"
    Write-Host "Using sccache for this Windows release build: $Sccache"
} else {
    Write-Host "sccache not used; building Windows release normally"
}

Write-Host "Building Windows x86_64 release binaries"
cargo build --release --locked --bins --features desktop-gui --target x86_64-pc-windows-msvc
if ($LASTEXITCODE -ne 0) {
    cargo build --release --locked --bins --features desktop-gui
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed"
    }
    $Binary = Join-Path $Root "target\release\osminiai.exe"
    $DesktopBinary = Join-Path $Root "target\release\OSminiAI-Desktop.exe"
} else {
    $Binary = Join-Path $Root "target\x86_64-pc-windows-msvc\release\osminiai.exe"
    $DesktopBinary = Join-Path $Root "target\x86_64-pc-windows-msvc\release\OSminiAI-Desktop.exe"
}

if (-not (Test-Path $Binary)) {
    throw "Windows release binary was not produced: $Binary"
}
if (-not (Test-Path $DesktopBinary)) {
    throw "Windows desktop binary was not produced: $DesktopBinary"
}

$Name = "osminiai-v$Version-win64"
$Payload = Join-Path $Stage $Name
if (Test-Path $Payload) {
    Remove-Item -Recurse -Force $Payload
}
New-Item -ItemType Directory -Force -Path $Payload | Out-Null
Copy-Item $Binary (Join-Path $Payload "osminiai.exe")
Copy-Item $DesktopBinary (Join-Path $Payload "OSminiAI-Desktop.exe")

# The built-in Tailscale helper (tailnet) ships beside the OSminiAI program.
# OSMINIAI_TAILNET_HELPER_DIR may point at a folder with a prebuilt osminiai-tailnet.exe.
$HelperDest = Join-Path $Payload "osminiai-tailnet.exe"
$PrebuiltHelper = $null
if ($env:OSMINIAI_TAILNET_HELPER_DIR) {
    $Candidate = Join-Path $env:OSMINIAI_TAILNET_HELPER_DIR "osminiai-tailnet.exe"
    if (Test-Path -LiteralPath $Candidate -PathType Leaf) { $PrebuiltHelper = $Candidate }
}
if ($PrebuiltHelper) {
    Copy-Item -LiteralPath $PrebuiltHelper -Destination $HelperDest -Force
} elseif (Get-Command go -ErrorAction SilentlyContinue) {
    $PrevCgo = $env:CGO_ENABLED; $PrevGoos = $env:GOOS; $PrevGoarch = $env:GOARCH; $PrevToolchain = $env:GOTOOLCHAIN
    $env:CGO_ENABLED = "0"; $env:GOOS = "windows"; $env:GOARCH = "amd64"; $env:GOTOOLCHAIN = "auto"
    Push-Location (Join-Path $Root "tailnet")
    try {
        go build -trimpath -ldflags "-s -w" -o $HelperDest ./helper
        if ($LASTEXITCODE -ne 0) { throw "go build of osminiai-tailnet.exe failed" }
    } finally {
        Pop-Location
        $env:CGO_ENABLED = $PrevCgo; $env:GOOS = $PrevGoos; $env:GOARCH = $PrevGoarch; $env:GOTOOLCHAIN = $PrevToolchain
    }
} else {
    throw "cannot provide osminiai-tailnet.exe: install Go or set OSMINIAI_TAILNET_HELPER_DIR to a folder with the prebuilt helper"
}
if (-not (Test-Path -LiteralPath $HelperDest -PathType Leaf)) { throw "osminiai-tailnet.exe was not bundled" }
Write-Host "bundled osminiai-tailnet.exe beside the OSminiAI program"
Copy-Item "README.md", "BENCHMARKS.md", "LICENSE", "COMMERCIAL-LICENSE.md", "THIRD_PARTY_NOTICES", "adapters.json" $Payload
New-Item -ItemType Directory -Force -Path (Join-Path $Payload "skills") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $Payload "docs") | Out-Null
Copy-Item "docs\agent-automation.md" (Join-Path $Payload "docs")
Copy-Item "skills\*.json" (Join-Path $Payload "skills")
$FreeStackDest = Join-Path $Payload "free-ai-stack"
New-Item -ItemType Directory -Force -Path $FreeStackDest | Out-Null
Get-ChildItem -Force "free-ai-stack" | Copy-Item -Destination $FreeStackDest -Recurse -Force
foreach ($Skip in @(".env", ".venv", ".modal-secret.env", "router\.litellm_config.runtime.yaml", "router\.litellm_config.cloud.yaml")) {
    $SkipPath = Join-Path $FreeStackDest $Skip
    if (Test-Path -LiteralPath $SkipPath) { Remove-Item -LiteralPath $SkipPath -Recurse -Force }
}
Get-ChildItem -Path $FreeStackDest -Recurse -Directory -Filter "__pycache__" -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force

$BrowserRuntimeDir = $env:OSMINIBROWSER_RUNTIME_DIR_WINDOWS
if ($BrowserRuntimeDir) {
    if (-not (Test-Path -LiteralPath $BrowserRuntimeDir -PathType Container)) { throw "Missing Windows browser directory" }
    python scripts/check-browser-payload.py windows $BrowserRuntimeDir
    if ($LASTEXITCODE -ne 0) { throw "Invalid Windows browser runtime" }
    New-Item -ItemType Directory -Force -Path (Join-Path $Payload "osminibrowser") | Out-Null
    Copy-Item (Join-Path $BrowserRuntimeDir "*") (Join-Path $Payload "osminibrowser") -Recurse -Force
    Write-Host "bundled OSminiBrowser runtime from $BrowserRuntimeDir into osminibrowser\"
}

$ZipPath = Join-Path $Dist "$Name.zip"
if (Test-Path $ZipPath) {
    Remove-Item -Force $ZipPath
}
Compress-Archive -Path $Payload -DestinationPath $ZipPath

$Archives = Get-ChildItem -Path $Dist -File | Where-Object {
    $_.Name -like "osminiai-v$Version-*.zip" -or $_.Name -like "osminiai-v$Version-*.tar.gz"
}
$Sums = Join-Path $Dist "SHA256SUMS.txt"
$Lines = foreach ($Archive in $Archives) {
    $Hash = (Get-FileHash -Algorithm SHA256 -Path $Archive.FullName).Hash.ToLowerInvariant()
    "$Hash  $($Archive.Name)"
}
Set-Content -Path $Sums -Value $Lines -Encoding ascii

Copy-Item $ZipPath (Join-Path $Releases "$Name.zip") -Force
Copy-Item $Sums (Join-Path $Releases "SHA256SUMS.txt") -Force

Write-Host "wrote $ZipPath"
Get-Content $Sums

if ($null -eq $PrevWrapper) { Remove-Item Env:RUSTC_WRAPPER -ErrorAction SilentlyContinue } else { $env:RUSTC_WRAPPER = $PrevWrapper }
if ($null -eq $PrevIncremental) { Remove-Item Env:CARGO_INCREMENTAL -ErrorAction SilentlyContinue } else { $env:CARGO_INCREMENTAL = $PrevIncremental }
