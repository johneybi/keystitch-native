param([switch]$Activate)
$ErrorActionPreference = 'Stop'
$config = Join-Path $env:LOCALAPPDATA 'KeyStitch/config.toml'
if (-not (Test-Path $config) -or [string]::IsNullOrWhiteSpace([IO.File]::ReadAllText($config))) { throw 'Configure the paired device first.' }
$destination = Join-Path $env:LOCALAPPDATA 'Programs/KeyStitch'
$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
$taskName = "KeyStitch-$($identity.User.Value)"
$task = Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue
if ($task) {
    Stop-ScheduledTask -TaskName $taskName
    Disable-ScheduledTask -TaskName $taskName | Out-Null
}
$staged = "$destination.install.$PID"
if (Test-Path $staged) { throw "Staging directory exists: $staged" }
New-Item -ItemType Directory -Path $staged -Force | Out-Null
foreach ($file in @('keystitch-agent.exe','keystitchctl.exe','agent-control.ps1','register-agent.ps1','configure-beta.ps1','BUILD-INFO.txt','BETA.md','LICENSE')) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination $staged
}
$backup = $null
if (Test-Path $destination) {
    $backup = "$destination.backup.$([DateTimeOffset]::Now.ToUnixTimeSeconds())"
    Move-Item -LiteralPath $destination -Destination $backup
}
try { Move-Item -LiteralPath $staged -Destination $destination } catch {
    if ($backup) { Move-Item -LiteralPath $backup -Destination $destination }
    throw
}
if ($Activate) { & (Join-Path $destination 'agent-control.ps1') start }
Write-Output "Installed at $destination. Run agent-control.ps1 start to activate."
