param(
    [Parameter(Mandatory = $true)][string]$Agent,
    [Parameter(Mandatory = $true)][string]$Config
)
$ErrorActionPreference = 'Stop'
$agentPath = (Resolve-Path -LiteralPath $Agent).Path
$configPath = (Resolve-Path -LiteralPath $Config).Path
$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
$taskName = "KeyStitch-$($identity.User.Value)"
$principal = New-ScheduledTaskPrincipal -UserId $identity.Name -LogonType Interactive -RunLevel Limited
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $identity.Name
$action = New-ScheduledTaskAction -Execute $agentPath -Argument ('--config "' + $configPath + '"')
$settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1) -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
Register-ScheduledTask -TaskName $taskName -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force | Out-Null
Write-Output $taskName
