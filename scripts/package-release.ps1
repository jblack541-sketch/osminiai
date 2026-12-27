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

foreach ($Required in @("README.md", "BENCHMARKS.md", "LICENSE", "COMMERCIAL-LICENSE.md", "THIRD_PARTY_NOTICES", "adapters.json", "skills\page-snapshot.json", "skills\blender-preview.json")) {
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
Copy-Item "README.md", "BENCHMARKS.md", "LICENSE", "COMMERCIAL-LICENSE.md", "THIRD_PARTY_NOTICES", "adapters.json" $Payload
New-Item -ItemType Directory -Force -Path (Join-Path $Payload "skills") | Out-Null
Copy-Item "skills\*.json" (Join-Path $Payload "skills")

$BrowserRuntimeDir = $env:OSMINIBROWSER_RUNTIME_DIR
if ($BrowserRuntimeDir -and (Test-Path $BrowserRuntimeDir -PathType Container)) {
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
