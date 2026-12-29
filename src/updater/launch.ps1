# Only this short-lived launcher belongs to the caller's job. WMI creates
# the worker in the calling user's session without inheriting the job.
$ErrorActionPreference = 'Stop'
try {
    $startup = ([wmiclass]'Win32_ProcessStartup').CreateInstance()
    $startup.ShowWindow = 0
    $command = '"' + $PSHOME + '\powershell.exe" -NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand ' + $env:OSMINIAI_WORKER
    $result = ([wmiclass]'Win32_Process').Create($command, [Environment]::CurrentDirectory, $startup)
    $code = $result.ReturnValue
    if ($code -eq 0 -and $result.ProcessId -gt 0) { exit 0 }
    $reason = switch ($code) {
        0  { 'missing worker process ID' }
        2  { 'access denied' }
        3  { 'insufficient privilege' }
        8  { 'unknown failure' }
        9  { 'path not found' }
        21 { 'invalid parameter' }
        default { 'unexpected result' }
    }
    $message = "WMI Win32_Process.Create returned $code ($reason)"
} catch {
    $message = "WMI worker launch failed: $($_.Exception.Message)"
    $code = 1
}
if ($env:OSMINIAI_LAUNCH_ERROR) {
    [IO.File]::WriteAllText($env:OSMINIAI_LAUNCH_ERROR, $message)
}
[Console]::Error.WriteLine($message)
if (!$code) { exit 1 }
exit $code
