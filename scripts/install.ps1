param(
    [string]$Version = $env:OSMINIAI_VERSION,
    [switch]$Uninstall = ($env:OSMINIAI_UNINSTALL -eq '1'),
    [switch]$NoPath = ($env:OSMINIAI_NO_PATH -eq '1')
)
& {
    $ErrorActionPreference = 'Stop'
    $root = Join-Path $env:LOCALAPPDATA 'OSminiAI'
    $current = Join-Path $root 'current'
    $versions = Join-Path $root 'versions'
    $shortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\OSminiAI.lnk'
    $desktop = Join-Path $current 'OSminiAI-Desktop.exe'

    function Set-UserPathEntry([bool]$Remove) {
        # Keep unexpanded variables and the registry value type (PS 5.1+ compatible).
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
        try {
            $raw = $key.GetValue('Path', $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
            if ($null -ne $raw) { $kind = $key.GetValueKind('Path') }
            $normCurrent = $current.TrimEnd('\')
            $entries = @()
            if ($raw) {
                $entries = @(([string]$raw).Split(';') | Where-Object {
                    -not $_.TrimEnd('\').Equals($normCurrent, [StringComparison]::OrdinalIgnoreCase)
                })
            }
            $filtered = $entries -join ';'
            if ($Remove) {
                if ($raw -and $filtered -ne [string]$raw) { $key.SetValue('Path', $filtered, $kind) }
            } elseif (-not $raw -or $filtered -eq [string]$raw) {
                $updated = [string]$raw
                if ($updated -and -not $updated.EndsWith(';')) { $updated += ';' }
                $key.SetValue('Path', ($updated + $current), $kind)
            }
        } finally { $key.Dispose() }
    }

    function Remove-ActiveDirectory($Path) {
        if (Test-Path -LiteralPath $Path) {
            if ((Get-Item -LiteralPath $Path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
                [IO.Directory]::Delete($Path)
            } else {
                Remove-Item -LiteralPath $Path -Recurse -Force
            }
        }
    }

    function Assert-Closed {
        $normRoot = $root.TrimEnd('\') + '\'
        $running = Get-Process | Where-Object {
            $p = $null
            try { $p = $_.Path } catch { $p = $null }
            $p -and $p.StartsWith($normRoot, [StringComparison]::OrdinalIgnoreCase)
        }
        if ($running) {
            throw 'Close OSminiAI and rerun this command. Any staged release is saved.'
        }
    }

    $shell = New-Object -ComObject WScript.Shell

    if ($Uninstall) {
        Assert-Closed
        Remove-ActiveDirectory $current
        if (Test-Path -LiteralPath $versions) { Remove-Item -LiteralPath $versions -Recurse -Force }
        foreach ($extra in 'staged', 'update-state.json', 'update.lock') {
            $p = Join-Path $root $extra
            if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Recurse -Force }
        }
        if ((Test-Path -LiteralPath $root) -and (@(Get-ChildItem -LiteralPath $root -Force).Count -eq 0)) {
            Remove-Item -LiteralPath $root -Force
        }
        if (Test-Path -LiteralPath $shortcut) {
            $target = $shell.CreateShortcut($shortcut).TargetPath
            if ($target) {
                $normTarget = [IO.Path]::GetFullPath($target)
                $normDesktop = [IO.Path]::GetFullPath($desktop)
                $normRoot = [IO.Path]::GetFullPath($root).TrimEnd('\') + '\'
                if ($normTarget.Equals($normDesktop, [StringComparison]::OrdinalIgnoreCase) -or
                    $normTarget.StartsWith($normRoot, [StringComparison]::OrdinalIgnoreCase)) {
                    Remove-Item -LiteralPath $shortcut -Force
                }
            }
        }
        Set-UserPathEntry $true
        Write-Host 'Uninstalled. Your .osminiai workspaces were left alone. Open a new terminal.'
        return
    }

    if (-not [Environment]::Is64BitOperatingSystem) { throw 'Requires 64-bit Windows.' }
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    if (-not $Version) {
        $Version = (Invoke-RestMethod -Uri 'https://api.github.com/repos/jblack541-sketch/osminiai/releases/latest' -Headers @{ 'User-Agent' = 'OSminiAI-Installer' }).tag_name
    }
    $v = $Version -replace '^v', ''
    if ($v -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') { throw 'Expected version X.Y.Z' }

    $name = "osminiai-v$v-win64"
    $base = $env:OSMINIAI_DOWNLOAD_BASE
    if (-not $base) { $base = 'https://github.com/jblack541-sketch/osminiai/releases/download' }
    $dest = Join-Path $versions $v
    [IO.Directory]::CreateDirectory($versions) | Out-Null
    $tmp = Join-Path $root ([guid]::NewGuid().ToString())
    [IO.Directory]::CreateDirectory($tmp) | Out-Null

    try {
        if (-not (Test-Path -LiteralPath (Join-Path $dest '.osminiai-version'))) {
            if (Test-Path -LiteralPath $dest) { throw "Unmanaged directory $dest" }
            $zip = Join-Path $tmp "$name.zip"
            $sums = Join-Path $tmp 'sums'
            Invoke-WebRequest -UseBasicParsing -Uri "$base/v$v/$name.zip" -OutFile $zip
            Invoke-WebRequest -UseBasicParsing -Uri "$base/v$v/SHA256SUMS.txt" -OutFile $sums
            $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash
            $pattern = "^" + [regex]::Escape($hash) + "\s+\*?(\./)?" + [regex]::Escape("$name.zip") + "\s*$"
            if (-not (Get-Content -LiteralPath $sums | Where-Object { $_ -match $pattern })) {
                throw 'SHA256 mismatch or missing checksum'
            }
            Expand-Archive -LiteralPath $zip -DestinationPath $tmp
            $extracted = Join-Path $tmp $name
            foreach ($file in 'osminiai.exe', 'OSminiAI-Desktop.exe') {
                if (-not (Test-Path -LiteralPath (Join-Path $extracted $file))) { throw "Missing $file" }
            }
            Set-Content -LiteralPath (Join-Path $extracted '.osminiai-version') -Value $v -Encoding ASCII
            [IO.Directory]::Move($extracted, $dest)
        }

        $previous = Get-Content -LiteralPath (Join-Path $current '.osminiai-version') -ErrorAction SilentlyContinue
        if ($previous) { $previous = $previous.Trim() }
        if ($previous -ne $v) {
            Assert-Closed
            $next = Join-Path $tmp 'next'
            try {
                New-Item -ItemType Junction -Path $next -Target $dest | Out-Null
            } catch {
                Remove-ActiveDirectory $next
                Copy-Item -LiteralPath $dest -Destination $next -Recurse
            }
            $old = Join-Path $root ("old-" + [guid]::NewGuid().ToString())
            if (Test-Path -LiteralPath $current) { [IO.Directory]::Move($current, $old) }
            try {
                [IO.Directory]::Move($next, $current)
            } catch {
                if (Test-Path -LiteralPath $old) { [IO.Directory]::Move($old, $current) }
                throw 'Close OSminiAI and rerun to activate the staged version.'
            }
            Remove-ActiveDirectory $old
            Get-ChildItem -LiteralPath $versions -Directory | Where-Object {
                $_.Name -ne $v -and $_.Name -ne $previous -and (Test-Path -LiteralPath (Join-Path $_.FullName '.osminiai-version'))
            } | Remove-Item -Recurse -Force
        }

        if (-not $NoPath) { Set-UserPathEntry $false }
        [IO.Directory]::CreateDirectory((Split-Path -Parent $shortcut)) | Out-Null
        $link = $shell.CreateShortcut($shortcut)
        $link.TargetPath = $desktop
        $link.WorkingDirectory = $current
        $link.Save()

        Write-Host "Installed OSminiAI $v. Open a new terminal.
osminiai --version
osminiai guide
osminiai connect --list
osminiai connect --all
Enable automatic updates: osminiai update --auto on
Uninstall: run install.ps1 -Uninstall or set OSMINIAI_UNINSTALL=1 and rerun."
    } finally {
        $nextCleanup = Join-Path $tmp 'next'
        Remove-ActiveDirectory $nextCleanup
        if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force -Recurse }
    }
}
