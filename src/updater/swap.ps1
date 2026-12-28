# Static -Command script. All paths and arguments arrive as data over stdin.
$ErrorActionPreference = 'Stop'
$reader = [IO.StreamReader]::new([Console]::OpenStandardInput(), [Text.Encoding]::UTF8)
$job = $reader.ReadToEnd() | ConvertFrom-Json
$reader.Dispose()
if (!$job.files) { exit 1 }
# The parent waits for our acknowledgement, so acquire its handle first.
$parentProcess = Get-Process -Id $job.parent
[void]$parentProcess.Handle
$ack = [Console]::OpenStandardOutput()
$ack.WriteByte(1)
$ack.Flush()
$ack.Dispose()
# No further pipe I/O. A successful Move consumes the stage. Leave all
# unprocessed stages intact on timeout, swap failure or rollback failure.
try {
    if (!$parentProcess.WaitForExit(120000)) { throw 'Parent did not exit within two minutes.' }
    $deadline = [DateTime]::UtcNow.AddMinutes(2)
    foreach ($file in $job.files) {
        $counter = 0
        $old = $null
        while ([IO.File]::Exists($file.target)) {
            $counter++
            $candidate = $file.target + '.old-' + [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() + '-' + $PID + '-' + $counter
            try {
                [IO.File]::Move($file.target, $candidate)
                $old = $candidate
                break
            } catch {
                if ([DateTime]::UtcNow -gt $deadline) { throw }
                Start-Sleep -Milliseconds 250
            }
        }
        try {
            [IO.File]::Move($file.stage, $file.target)
        } catch {
            if ($old) { [IO.File]::Move($old, $file.target) }
            throw
        }
        if ($old) {
            try { [IO.File]::Delete($old) } catch {}
        }
    }
    if ($job.restart) {
        $start = New-Object System.Diagnostics.ProcessStartInfo
        $start.UseShellExecute = $false
        $start.FileName = $job.exe
        $start.Arguments = $job.arguments
        [void][Diagnostics.Process]::Start($start)
    }
} catch {
    $failure = $_.Exception.Message
    try {
        $log = [IO.Path]::Combine([IO.Path]::GetDirectoryName($job.exe), 'osminiai-update.log')
        [IO.File]::WriteAllText($log, ([DateTime]::UtcNow.ToString('o') + ' ' + $failure))
    } catch {}
    exit 1
}
