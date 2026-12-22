#!/bin/sh
set -eu
[ "$#" -eq 1 ] || { echo 'Usage: packaging/macos/build-beta.sh <pinned Virtual HID SDK>' >&2; exit 2; }
version=$(cat packaging/VERSION)
output="target/keystitch-beta/KeyStitch-$version-macos"
cargo build --locked --profile beta --no-default-features --features macos-vhid --bin keystitch-agent --bin lan-mouse --bin ime-wire-probe
macos-vhid/build.sh "$1"
mkdir -p "$output/KeyStitch.app/Contents/MacOS" "$output/launchd"
install -m755 target/beta/keystitch-agent "$output/KeyStitch.app/Contents/MacOS/keystitch-agent"
install -m755 target/beta/lan-mouse "$output/KeyStitch.app/Contents/MacOS/keystitchctl"
install -m755 target/keystitch-vhid/helper "$output/vhid-helper"
cp packaging/macos/Info.plist "$output/KeyStitch.app/Contents/Info.plist"
cp packaging/macos/*.plist.in packaging/macos/org.pqrs.service.daemon.Karabiner-VirtualHIDDevice-Daemon.plist "$output/launchd/"
cp packaging/macos/install-beta.sh packaging/macos/configure-beta.sh packaging/macos/agent-control.sh "$output/"
cp packaging/BETA.md LICENSE "$output/"
printf 'Version: %s\nCommit: %s\n' "$version" "$(git rev-parse HEAD)" > "$output/BUILD-INFO.txt"
codesign --force --sign - "$output/vhid-helper"
codesign --force --sign - "$output/KeyStitch.app/Contents/MacOS/keystitchctl"
codesign --force --sign - "$output/KeyStitch.app"
codesign --verify --strict --deep "$output/KeyStitch.app"
/usr/bin/ditto -c -k --keepParent "$output" "$output.zip"
echo "$output.zip"
