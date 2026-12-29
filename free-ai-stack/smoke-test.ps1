param([ValidateSet('fast','reasoning','local-private')][string]$Reply)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$python = '.\.venv\Scripts\python.exe'
if (-not (Test-Path $python)) { $python = 'python' }
$options = @()
if ($Reply) { $options += @('--reply', $Reply) }
& $python router\stack.py check @options
exit $LASTEXITCODE
