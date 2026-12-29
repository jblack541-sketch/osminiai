# $path is supplied by the encoded launcher. Never evaluate job data as code.
$ErrorActionPreference = 'Stop'
$job = ConvertFrom-Json -InputObject ([IO.File]::ReadAllText($path))
if (!$job.files) { exit 1 }
$dir = [IO.Path]::GetDirectoryName($path)
$log = [IO.Path]::Combine([IO.Path]::GetDirectoryName($job.exe), 'osminiai-update.log')
function LogMessage($message) {
    try {
        [IO.File]::AppendAllText($log, ([DateTime]::UtcNow.ToString('o') + " worker=$PID " + $message + [Environment]::NewLine))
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
try {
    $parentProcess = Get-Process -Id $job.parent
    [void]$parentProcess.Handle
    # Publish only after closing the file so the parent can rename it immediately.
    $pending = [IO.Path]::Combine($dir, 'pending')
    [IO.File]::WriteAllText($pending, '1')
    [IO.File]::Move($pending, [IO.Path]::Combine($dir, 'ready'))
    $exited = $parentProcess.WaitForExit(120000)
    $parentProcess.Dispose()
    $go = [IO.Path]::Combine($dir, 'go')
    if (![IO.File]::Exists($go)) { exit 1 }
    try {
        [IO.File]::Delete($go)
        [IO.File]::Delete($path)
        [IO.Directory]::Delete($dir)
    } catch { LogMessage 'handoff cleanup failed' }
    try {
        if (!$exited) { throw 'Parent did not exit within two minutes.' }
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
                break
            } catch {
                $failure = $_.Exception.Message
                if ($lastFailure -ne $failure) {
                    LogMessage "attempt $attempt failed: $failure"
                    $lastFailure = $failure
                }
                RestoreBatch $installed $backups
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
    exit 1
}
