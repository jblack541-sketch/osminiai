$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$adapters = @{}
Get-NetAdapter | ForEach-Object { $adapters[[int]$_.InterfaceIndex] = $_.InterfaceType }
$networks = New-Object System.Collections.ArrayList
Get-NetConnectionProfile | ForEach-Object {
    [void]$networks.Add(@([int]$adapters[[int]$_.InterfaceIndex], [string]$_.NetworkCategory, [string]$_.IPv4Connectivity, [string]$_.IPv6Connectivity))
}
$fw = New-Object -ComObject HNetCfg.FwPolicy2
$rules = New-Object System.Collections.ArrayList
foreach ($r in $fw.Rules) {
    if (-not $r.Enabled -or $r.Direction -ne 1 -or $r.Action -ne 1) { continue }
    $prof = [int]$r.Profiles
    $pnames = @()
    if ($prof -band 1) { $pnames += 'Domain' }
    if ($prof -band 2) { $pnames += 'Private' }
    if ($prof -band 4) { $pnames += 'Public' }
    $pstr = if ($pnames.Count -eq 3 -or $prof -eq 2147483647) { 'Any' } else { $pnames -join ', ' }
    $proto = switch ([int]$r.Protocol) { 6 { 'TCP' } 17 { 'UDP' } 256 { 'Any' } default { [string]$r.Protocol } }
    $lports = New-Object System.Collections.ArrayList
    if ([string]::IsNullOrWhiteSpace($r.LocalPorts) -or $r.LocalPorts -eq '*') {
        [void]$lports.Add('Any')
    } else {
        foreach ($p in ($r.LocalPorts -split ',')) { [void]$lports.Add($p.Trim()) }
    }
    $app = if ([string]::IsNullOrWhiteSpace($r.ApplicationName)) { 'Any' } else { [string]$r.ApplicationName }
    [void]$rules.Add(@($pstr, $proto, $lports, $app))
}
@{networks=$networks; rules=$rules} | ConvertTo-Json -Compress -Depth 5
