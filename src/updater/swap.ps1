# $path is supplied by the encoded launcher. Never evaluate job data as code.
$ErrorActionPreference = 'Stop'
$job = ConvertFrom-Json -InputObject ([IO.File]::ReadAllText($path))
$exeName = [IO.Path]::GetFileName($job.exe)
$dir = [IO.Path]::GetDirectoryName($path)
$log = [IO.Path]::Combine([IO.Path]::GetDirectoryName($job.exe), 'osminiai-update.log')
function LogMessage($message) {
    try {
        [IO.File]::AppendAllText($log, ([DateTime]::UtcNow.ToString('o') + " worker=$PID exe=$exeName " + $message + [Environment]::NewLine))
    } catch {}
}
function MoveItemExact($item, $source, $destination, $phase) {
    try {
        if ($item.directory) { [IO.Directory]::Move($source, $destination) }
        else { [IO.File]::Move($source, $destination) }
    } catch {
        $cause = $_.Exception.GetBaseException()
        $from = [IO.Path]::GetFileName($source)
        $to = [IO.Path]::GetFileName($destination)
        throw "$phase $from -> $to (HRESULT $($cause.HResult), $($cause.GetType().Name))"
    }
}
function RemoveItemExact($item, $name) {
    try {
        if ($item.directory) { [IO.Directory]::Delete($name, $true) }
        else { [IO.File]::Delete($name) }
    } catch { LogMessage "cleanup failed: $([IO.Path]::GetFileName($name))" }
}
function RestoreBatch($installed, $backups) {
    # Retry transient rollback locks independently of the update deadline.
    # Always attempt remaining restores, even if one move stays blocked.
    $until = [DateTime]::UtcNow.AddMinutes(2)
    $failed = @()
    # An entry can occur in both lists. Undo its install first, then
    # restore its original in the second pass.
    $index = 0
    foreach ($item in ($installed + $backups)) {
        $undo = $index -lt $installed.Count
        $index++
        $reported = $false
        while ($true) {
            try {
                if ($undo) { MoveItemExact $item $item.target $item.stage 'rollback' }
                else { MoveItemExact $item $item.old $item.target 'restore' }
                break
            } catch {
                if (!$reported) {
                    LogMessage "retrying: $($_.Exception.Message)"
                    $reported = $true
                }
                if ([DateTime]::UtcNow -ge $until) {
                    $failed += $_.Exception.Message
                    break
                }
                Start-Sleep -Milliseconds 250
            }
        }
    }
    if ($failed.Count) { throw ($failed -join ', ') }
}
# The staged sources passed Rust validation. Confirm the same files arrived
# intact before removing backups or restarting a potentially damaged image.
function RepairHashes($files, $property) {
    $hash = [Security.Cryptography.SHA256]::Create()
    try {
        foreach ($item in $files) {
            $root = $item.$property
            if ($item.directory) {
                $paths = [IO.Directory]::GetFiles($root, '*', [IO.SearchOption]::AllDirectories)
                [Array]::Sort($paths, [StringComparer]::Ordinal)
            } else { $paths = @($root) }
            foreach ($filePath in $paths) {
                $stream = [IO.File]::OpenRead($filePath)
                try {
                    $relative = $filePath.Substring($root.Length)
                    $relative + '=' + [Convert]::ToBase64String($hash.ComputeHash($stream))
                } finally { $stream.Dispose() }
            }
        }
    } finally { $hash.Dispose() }
}
$workerLock = $null
$committed = $false
try {
    if (!$job.files) { throw 'Missing swap files' }
    if ($job.repairFailure) {
        $lockPath = [IO.Path]::Combine([IO.Path]::GetDirectoryName($job.exe), '.osminiai-repair-worker.lock')
        $workerLock = [IO.File]::Open($lockPath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
    }
    $parentProcess = Get-Process -Id $job.parent
    [void]$parentProcess.Handle
    # Publish only after closing the file so the parent can rename it immediately.
    $pending = [IO.Path]::Combine($dir, 'pending')
    [IO.File]::WriteAllText($pending, '1')
    [IO.File]::Move($pending, [IO.Path]::Combine($dir, 'ready'))
    $exited = $parentProcess.WaitForExit(120000)
    $parentProcess.Dispose()
    $go = [IO.Path]::Combine($dir, 'go')
    if (![IO.File]::Exists($go)) { throw 'Missing swap authorization' }
    $committed = $true
    try {
        [IO.File]::Delete($go)
        [IO.File]::Delete($path)
        [IO.Directory]::Delete($dir)
    } catch { LogMessage 'handoff cleanup failed' }
    try {
        if (!$exited) { throw 'Parent did not exit within two minutes.' }
        if ($job.repairFailure) { $expected = (RepairHashes $job.files 'stage') -join "`n" }
        $deadline = [DateTime]::UtcNow.AddMinutes(2)
        $attempt = 0
        $lastFailure = ''
        while ($true) {
            $attempt++
            $backups = @()
            $installed = @()
            try {
                foreach ($file in $job.files) {
                    if ([IO.File]::Exists($file.target) -or [IO.Directory]::Exists($file.target)) {
                        MoveItemExact $file $file.target $file.old 'backup'
                        $backups = @($file) + $backups
                    }
                }
                foreach ($file in $job.files) {
                    MoveItemExact $file $file.stage $file.target 'install'
                    $installed = @($file) + $installed
                }
                if ($job.repairFailure) {
                    try {
                        $actual = (RepairHashes $job.files 'target') -join "`n"
                        if ($expected -cne $actual) { throw 'Installed files differ from validated files' }
                    } catch {
                        throw "verification after swap failed: $($_.Exception.Message)"
                    }
                }
                break
            } catch {
                $failure = $_.Exception.Message
                if ($lastFailure -ne $failure) {
                    LogMessage "attempt $attempt failed: $failure"
                    $lastFailure = $failure
                }
                RestoreBatch $installed $backups
                if ($failure -like 'verification after swap failed:*') { throw $failure }
                if ([DateTime]::UtcNow -ge $deadline) { throw "timeout after $attempt attempts: $failure" }
                Start-Sleep -Milliseconds 250
            }
        }
    } catch {
        foreach ($file in $job.files) { RemoveItemExact $file $file.stage }
        throw
    }
    foreach ($file in $backups) { RemoveItemExact $file $file.old }
    LogMessage "swap complete after $attempt attempts"
    if ($job.restart) {
        $deadline = [DateTime]::UtcNow.AddSeconds(45)
        $attempt = 0
        $ok = $false
        while ([DateTime]::UtcNow -lt $deadline) {
            $attempt++
            try {
                $start = New-Object System.Diagnostics.ProcessStartInfo
                $start.UseShellExecute = $false
                $start.FileName = $job.exe
                $start.Arguments = $job.arguments
                if ($job.env) {
                    foreach ($entry in $job.env.PSObject.Properties) {
                        $start.EnvironmentVariables[$entry.Name] = [string]$entry.Value
                    }
                }
                if ($job.cwd) { $start.WorkingDirectory = $job.cwd } else { $start.WorkingDirectory = [IO.Path]::GetDirectoryName($job.exe) }
                $process = [Diagnostics.Process]::Start($start)
                Start-Sleep -Milliseconds 1500
                if ($process -and -not $process.HasExited) {
                    LogMessage "restarted $([IO.Path]::GetFileName($job.exe)) pid=$($process.Id) attempt=$attempt"
                    $ok = $true
                    break
                }
                $code = if ($process) { $process.ExitCode } else { 'none' }
                LogMessage "restart attempt $attempt exited early code=$code"
            } catch {
                LogMessage "restart attempt $attempt failed: $($_.Exception.Message)"
            }
            Start-Sleep -Milliseconds 750
        }
        if (-not $ok) {
            $message = 'OSminiAI installed the update but could not reopen the app. Start OSminiAI again.'
            LogMessage $message
            try {
                Add-Type -AssemblyName System.Windows.Forms
                [System.Windows.Forms.MessageBox]::Show($message, 'OSminiAI') | Out-Null
            } catch {}
        }
    }
} catch {
    LogMessage "failed: $($_.Exception.Message)"
    if ($committed -and $job.repairFailure) {
        try { [IO.File]::WriteAllText($job.repairFailure, 'failed') }
        catch { LogMessage "failed to record backoff: $($_.Exception.Message)" }
    }
    exit 1
} finally {
    if ($workerLock) { $workerLock.Dispose() }
}
