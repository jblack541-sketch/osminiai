param(
    [string]$Version = $env:OSMINIAI_VERSION,
    [switch]$Uninstall = ($env:OSMINIAI_UNINSTALL -eq '1'),
    [switch]$NoPath = ($env:OSMINIAI_NO_PATH -eq '1')
)
& {
    $ErrorActionPreference = 'Stop'
    $prefix = $env:LOCALAPPDATA
    if ($env:OSMINIAI_PREFIX) {
        if ($env:OSMINIAI_PREFIX -notmatch '^[A-Za-z]:[\\/]') { throw 'Use an absolute local drive path for OSMINIAI_PREFIX' }
        $prefix = [IO.Path]::GetFullPath($env:OSMINIAI_PREFIX)
    }
    $root = Join-Path $prefix 'OSminiAI'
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
        $previous = Get-Content -LiteralPath (Join-Path $current '.osminiai-version') -ErrorAction SilentlyContinue
        if ($previous) { $previous = ([string]@($previous)[0]).Trim() }

        # Always fetch the published checksums, even when this version is cached,
        # so a corrupt or tampered release can never be activated from the cache.
        $zipName = "$name.zip"
        $sums = Join-Path $tmp 'sums'
        try {
            Invoke-WebRequest -UseBasicParsing -Uri "$base/v$v/SHA256SUMS.txt" -OutFile $sums
        } catch {
            throw "Could not fetch SHA256SUMS.txt for v${v}; refusing to install. $($_.Exception.Message)"
        }
        $expected = $null
        $pattern = '^([0-9A-Fa-f]{64})\s+\*?(\./)?' + [regex]::Escape($zipName) + '\s*$'
        foreach ($line in @(Get-Content -LiteralPath $sums)) {
            $m = [regex]::Match([string]$line, $pattern)
            if ($m.Success) { $expected = $m.Groups[1].Value.ToLowerInvariant(); break }
        }
        if (-not $expected) { throw "Missing checksum for $zipName in SHA256SUMS.txt" }

        $marker = '.osminiai-archive-sha256'
        $extracted = Join-Path $tmp $name
        # Download the archive, verify it against $expected and extract it to $extracted.
        $fetchVerified = {
            $zip = Join-Path $tmp $zipName
            Invoke-WebRequest -UseBasicParsing -Uri "$base/v$v/$zipName" -OutFile $zip
            $actual = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($actual -ne $expected) { throw "SHA256 mismatch for $zipName; refusing to install" }
            Expand-Archive -LiteralPath $zip -DestinationPath $tmp
            foreach ($file in 'osminiai.exe', 'OSminiAI-Desktop.exe') {
                if (-not (Test-Path -LiteralPath (Join-Path $extracted $file))) { throw "Missing $file" }
            }
            Set-Content -LiteralPath (Join-Path $extracted '.osminiai-version') -Value $v -Encoding ASCII
            Set-Content -LiteralPath (Join-Path $extracted $marker) -Value $actual -Encoding ASCII
        }

        $destMarker = Join-Path $dest $marker
        if (-not (Test-Path -LiteralPath (Join-Path $dest '.osminiai-version'))) {
            if (Test-Path -LiteralPath $dest) { throw "Unmanaged directory $dest" }
            . $fetchVerified
            [IO.Directory]::Move($extracted, $dest)
        } elseif (Test-Path -LiteralPath $destMarker) {
            $recorded = ''
            $markerLines = @(Get-Content -LiteralPath $destMarker)
            if ($markerLines.Count -gt 0) { $recorded = ([string]$markerLines[0]).Trim().ToLowerInvariant() }
            if ($recorded -ne $expected) {
                throw "Cached OSminiAI $v does not match the published SHA256SUMS.txt; refusing to activate it"
            }
        } else {
            # Cached by an older installer without a recorded hash: verify a fresh download.
            . $fetchVerified
            if ($previous -eq $v) {
                # Already the active version; keep it and record the verified hash.
                Copy-Item -LiteralPath (Join-Path $extracted $marker) -Destination $destMarker -Force
            } else {
                $oldCache = Join-Path $tmp 'old-cache'
                [IO.Directory]::Move($dest, $oldCache)
                try {
                    [IO.Directory]::Move($extracted, $dest)
                } catch {
                    [IO.Directory]::Move($oldCache, $dest)
                    throw "Could not replace cached $dest. $($_.Exception.Message)"
                }
            }
        }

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
