param([string]$Target = 'x86_64-pc-windows-gnu')
$ErrorActionPreference = 'Stop'
$version = (Get-Content packaging/VERSION -Raw).Trim()
$output = "target/keystitch-beta/KeyStitch-$version-windows"
cargo build --locked --profile beta --target $Target --no-default-features --bin keystitch-agent --bin lan-mouse --bin ime-wire-probe
if ($LASTEXITCODE -ne 0) { throw 'Rust build failed' }
New-Item -ItemType Directory -Path $output -Force | Out-Null
Copy-Item "target/$Target/beta/keystitch-agent.exe" "$output/keystitch-agent.exe" -Force
Copy-Item "target/$Target/beta/lan-mouse.exe" "$output/keystitchctl.exe" -Force
Copy-Item 'packaging/windows/configure-beta.ps1','packaging/windows/install-beta.ps1','packaging/windows/agent-control.ps1','packaging/windows/register-agent.ps1' $output -Force
Copy-Item packaging/BETA.md,LICENSE $output -Force
$commit = git rev-parse HEAD
if ($LASTEXITCODE -ne 0) { throw 'Cannot determine build commit' }
"Version: $version`nCommit: $commit" | Set-Content "$output/BUILD-INFO.txt" -Encoding ASCII
Compress-Archive -Path $output -DestinationPath "$output.zip" -Force
Write-Output "$output.zip"
