# Wait for the old OSminiAI process, then start the same program again.
# $path is the job file written by the updater.
$ErrorActionPreference = 'Stop'
$job = ConvertFrom-Json -InputObject ([IO.File]::ReadAllText($path))
[IO.File]::Delete($path)
$log = [IO.Path]::Combine([IO.Path]::GetDirectoryName($job.exe), 'osminiai-update.log')
function LogMessage($message) {
    try {
        [IO.File]::AppendAllText($log, ([DateTime]::UtcNow.ToString('o') + " relaunch=$PID " + $message + [Environment]::NewLine))
    } catch {}
}
function ShowFailure($message) {
    LogMessage $message
    try {
        Add-Type -AssemblyName System.Windows.Forms
        [System.Windows.Forms.MessageBox]::Show($message, 'OSminiAI') | Out-Null
    } catch {}
}
try {
    if ($job.parent -gt 0) {
        try {
            $parentProcess = Get-Process -Id $job.parent -ErrorAction Stop
            [void]$parentProcess.Handle
            if (-not $parentProcess.WaitForExit(120000)) {
                ShowFailure 'OSminiAI installed the update, but the previous window did not close, so it was not reopened. Start OSminiAI again.'
                exit 1
            }
            $parentProcess.Dispose()
        } catch {
            # The previous process already exited.
        }
    }
    $deadline = [DateTime]::UtcNow.AddSeconds(45)
    $attempt = 0
    while ([DateTime]::UtcNow -lt $deadline) {
        $attempt++
        try {
            $start = New-Object System.Diagnostics.ProcessStartInfo
            $start.UseShellExecute = $false
            $start.FileName = $job.exe
            $start.Arguments = [string]$job.arguments
            if ($job.cwd) { $start.WorkingDirectory = [string]$job.cwd }
            if ($job.env) {
                foreach ($entry in $job.env.PSObject.Properties) {
                    $start.EnvironmentVariables[$entry.Name] = [string]$entry.Value
                }
            }
            $started = [Diagnostics.Process]::Start($start)
            Start-Sleep -Milliseconds 1500
            if ($started -and -not $started.HasExited) {
                LogMessage "restarted $([IO.Path]::GetFileName($job.exe)) pid=$($started.Id) attempt=$attempt"
                exit 0
            }
            $code = if ($started) { $started.ExitCode } else { 'none' }
            LogMessage "attempt $attempt exited early code=$code"
        } catch {
            LogMessage "attempt $attempt failed: $($_.Exception.Message)"
        }
        Start-Sleep -Milliseconds 750
    }
    ShowFailure 'OSminiAI installed the update but could not reopen the app. Start OSminiAI again.'
    exit 1
} catch {
    ShowFailure "OSminiAI could not reopen after the update ($($_.Exception.Message)). Start OSminiAI again."
    exit 1
}
