$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$adapters = @{}
Get-NetAdapter | ForEach-Object { $adapters[[int]$_.InterfaceIndex] = $_.InterfaceType }
$networks = @(Get-NetConnectionProfile | ForEach-Object {
    ,@([int]$adapters[[int]$_.InterfaceIndex], [string]$_.NetworkCategory, [string]$_.IPv4Connectivity, [string]$_.IPv6Connectivity)
})
# Firewall filters share the rule InstanceID. Batch the queries to avoid
# launching two CIM queries per rule on machines with hundreds of rules.
$ports = @{}
Get-NetFirewallPortFilter -PolicyStore ActiveStore | ForEach-Object { $ports[$_.InstanceID] = $_ }
$apps = @{}
Get-NetFirewallApplicationFilter -PolicyStore ActiveStore | ForEach-Object { $apps[$_.InstanceID] = $_ }
$rules = @(Get-NetFirewallRule -PolicyStore ActiveStore -Enabled True -Direction Inbound -Action Allow | ForEach-Object {
    $port = $ports[$_.InstanceID]
    $app = $apps[$_.InstanceID]
    if ($port -and $app) {
        ,@([string]$_.Profile, [string]$port.Protocol, @($port.LocalPort), [string]$app.Program)
    }
})
@{networks=$networks; rules=$rules} | ConvertTo-Json -Compress -Depth 5
