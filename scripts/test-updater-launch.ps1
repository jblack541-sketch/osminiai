# Run with Windows PowerShell 5.1 in an interactive Windows session.
# Exercise the real WMI launcher with a probe that never touches an install.
$ErrorActionPreference = 'Stop'
$probe = @'
Add-Type -Name Window -Namespace Probe -MemberDefinition @"
[System.Runtime.InteropServices.DllImport("kernel32.dll")]
public static extern System.IntPtr GetConsoleWindow();
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool IsWindowVisible(System.IntPtr hwnd);
"@
$visible = [Probe.Window]::IsWindowVisible([Probe.Window]::GetConsoleWindow())
[IO.File]::WriteAllText($report, "$PID $visible")
'@

$report = [IO.Path]::GetTempFileName()
$previousWorker = $env:OSMINIAI_WORKER
$previousError = $env:OSMINIAI_LAUNCH_ERROR
try {
    $escaped = $report.Replace("'", "''")
    $worker = "`$ErrorActionPreference = 'Stop'`n`$report = '$escaped'`n$probe"
    $env:OSMINIAI_WORKER = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($worker))
    $env:OSMINIAI_LAUNCH_ERROR = $null
    & "$PSScriptRoot\..\src\updater\launch.ps1"
    if ($LASTEXITCODE -ne 0) { throw "Launcher exited with $LASTEXITCODE" }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 100
        $result = [IO.File]::ReadAllText($report)
    } until ($result -or $timer.Elapsed.TotalSeconds -ge 30)
    if (!$result) { throw 'Worker did not report console visibility' }
    if ($result -notmatch '^[0-9]+ False$') { throw "Expected hidden console, got $result" }
    Write-Output "Worker $($result.Split(' ')[0]) reported a hidden console."
} finally {
    $env:OSMINIAI_WORKER = $previousWorker
    $env:OSMINIAI_LAUNCH_ERROR = $previousError
    [IO.File]::Delete($report)
}
