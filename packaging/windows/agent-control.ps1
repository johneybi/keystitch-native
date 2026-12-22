param([Parameter(Mandatory=$true)][ValidateSet('start','stop','status')][string]$Action)
$ErrorActionPreference = 'Stop'
$identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
$taskName = "KeyStitch-$($identity.User.Value)"
switch ($Action) {
    'start' {
        $config = Join-Path $env:LOCALAPPDATA 'KeyStitch/config.toml'
        & (Join-Path $PSScriptRoot 'register-agent.ps1') -Agent (Join-Path $PSScriptRoot 'keystitch-agent.exe') -Config $config | Out-Null
        Enable-ScheduledTask -TaskName $taskName | Out-Null
        Start-ScheduledTask -TaskName $taskName
    }
    'stop' {
        if (Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue) {
            Stop-ScheduledTask -TaskName $taskName
            Disable-ScheduledTask -TaskName $taskName | Out-Null
        }
    }
    'status' { Get-ScheduledTask -TaskName $taskName | Select-Object TaskName, State }
}
