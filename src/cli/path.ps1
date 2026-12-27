$ErrorActionPreference='Stop'
$dir=$env:OSM_DIR.TrimEnd('\')
$key=[Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
try {
    $raw=[string]$key.GetValue('Path','',[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    $entries=@($raw.Split(';') | Where-Object {
        [Environment]::ExpandEnvironmentVariables($_.Trim().Trim('"')).TrimEnd('\') -ne $dir
    })
    $present=$entries.Count -ne $raw.Split(';').Count
    if ($env:OSM_MODE -eq 'check') {
        if ($present) { 'already_present' } else { 'missing' }
        return
    }
    if ($env:OSM_MODE -eq 'remove') {
        if (!$present) { 'absent'; return }
        $value=$entries -join ';'
        'removed'
    } elseif ($present) {
        'already_present'
        return
    } else {
        $value=$raw
        if ($value -and !$value.EndsWith(';')) { $value+=';' }
        $value+=$dir
        'installed'
    }
    $key.SetValue('Path',$value,[Microsoft.Win32.RegistryValueKind]::ExpandString)
} finally { $key.Dispose() }
Add-Type -Namespace OSminiAI -Name Native -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll", CharSet=System.Runtime.InteropServices.CharSet.Unicode, ExactSpelling=true)]
public static extern IntPtr SendMessageTimeoutW(IntPtr window,uint msg,UIntPtr w,string text,uint flags,uint timeout,out UIntPtr result);
'@
$result=[UIntPtr]::Zero
[void][OSminiAI.Native]::SendMessageTimeoutW([IntPtr]65535,26,[UIntPtr]::Zero,'Environment',2,5000,[ref]$result)
