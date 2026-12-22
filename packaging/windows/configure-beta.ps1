param(
    [Parameter(Mandatory=$true)][ValidateSet('fingerprint','sender')][string]$Mode,
    [string]$PeerFingerprint,
    [string]$PeerAddress,
    [ValidateRange(1,65535)][int]$ListenPort = 24991,
    [ValidateRange(1,65535)][int]$PeerPort = 24990,
    [ValidateSet('left','right','top','bottom')][string]$Position = 'right'
)
$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:LOCALAPPDATA 'KeyStitch'
$config = Join-Path $dir 'config.toml'
$cert = Join-Path $dir 'lan-mouse.pem'
$ctl = Join-Path $PSScriptRoot 'keystitchctl.exe'
New-Item -ItemType Directory -Path $dir -Force | Out-Null
if ($Mode -eq 'sender') {
    if ($PeerFingerprint -notmatch '^([0-9a-fA-F]{2}:){31}[0-9a-fA-F]{2}$') { throw 'Invalid fingerprint' }
    $peer = $PeerFingerprint.ToLowerInvariant()
    $address = [Net.IPAddress]::Parse($PeerAddress).ToString()
    if ((Test-Path $config) -and -not [string]::IsNullOrWhiteSpace([IO.File]::ReadAllText($config))) { throw "Existing config preserved: $config" }
    $content = @"
port = $ListenPort
capture_backend = "windows"
emulation_backend = "windows"
macos_ime_remap = true
clipboard_enabled = true
[authorized_fingerprints]
"$peer" = "Mac"
[[clients]]
ips = ["$address"]
port = $PeerPort
position = "$Position"
activate_on_startup = true
peer_fingerprint = "$peer"
"@
    $temporary = Join-Path $dir ([guid]::NewGuid().ToString() + '.tmp')
    try {
        [IO.File]::WriteAllText($temporary, $content, [Text.UTF8Encoding]::new($false))
        Move-Item -LiteralPath $temporary -Destination $config -Force
    } finally {
        if (Test-Path $temporary) { Remove-Item -LiteralPath $temporary }
    }
}
& $ctl --config $config --cert-path $cert fingerprint
if ($LASTEXITCODE -ne 0) { throw 'Cannot read device fingerprint' }
