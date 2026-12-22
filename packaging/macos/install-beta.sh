#!/bin/sh
set -eu
[ "$(id -u)" != 0 ] || { echo 'Run as the intended login user, not root.' >&2; exit 2; }
base=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
uid=$(id -u)
config="$HOME/Library/Application Support/KeyStitch/config.toml"
[ -s "$config" ] || { echo 'Configure the paired device first.' >&2; exit 2; }
app='/Applications/KeyStitch.app'
helper='/Library/PrivilegedHelperTools/com.keystitch.vhid-helper'
helper_label='com.keystitch.vhid-helper'
helper_plist="/Library/LaunchDaemons/$helper_label.plist"
driver_label='org.pqrs.service.daemon.Karabiner-VirtualHIDDevice-Daemon'
driver_plist="/Library/LaunchDaemons/$driver_label.plist"
driver='/Library/Application Support/org.pqrs/Karabiner-DriverKit-VirtualHIDDevice/Applications/Karabiner-VirtualHIDDevice-Daemon.app/Contents/MacOS/Karabiner-VirtualHIDDevice-Daemon'
[ -x "$driver" ] || { echo 'Install and approve the official Virtual HID Device driver first.' >&2; exit 2; }
codesign --verify --strict "$driver"
codesign --verify --strict --deep "$base/KeyStitch.app"
codesign --verify --strict "$base/vhid-helper"
sudo -v
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cp "$base/launchd/com.keystitch.vhid-helper.plist.in" "$scratch/helper.plist"
plutil -replace ProgramArguments.2 -string "$uid" "$scratch/helper.plist"
plutil -lint "$scratch/helper.plist" >/dev/null
cp "$base/launchd/com.keystitch.agent.plist.in" "$scratch/agent.plist"
plutil -replace ProgramArguments.2 -string "$config" "$scratch/agent.plist"
plutil -lint "$scratch/agent.plist" >/dev/null
# An already registered vendor job is reused. A manually running unmanaged
# vendor process must be stopped by its owner before creating a second job.
if ! sudo launchctl print "system/$driver_label" >/dev/null 2>&1; then
    if pgrep -f "^$driver$" >/dev/null 2>&1; then
        echo 'The vendor daemon is already running outside launchd. Stop that instance before installation.' >&2; exit 3
    fi
    if [ ! -e "$driver_plist" ]; then
        sudo install -o root -g wheel -m644 "$base/launchd/$driver_label.plist" "$driver_plist"
    else
        [ "$(plutil -extract ProgramArguments.0 raw "$driver_plist")" = "$driver" ] || { echo 'Existing vendor launchd configuration differs; preserved.' >&2; exit 3; }
    fi
    sudo launchctl bootstrap system "$driver_plist"
fi
# Stop only a previous KeyStitch service. User control remains with the old KVM
# until agent-control.sh start is requested.
if launchctl print "gui/$uid/com.keystitch.agent" >/dev/null 2>&1; then launchctl bootout "gui/$uid/com.keystitch.agent"; fi
if sudo launchctl print "system/$helper_label" >/dev/null 2>&1; then sudo launchctl bootout "system/$helper_label"; fi
sudo mkdir -p /Library/PrivilegedHelperTools
sudo install -o root -g wheel -m755 "$base/vhid-helper" "$helper"
sudo install -o root -g wheel -m644 "$scratch/helper.plist" "$helper_plist"
staged="/Applications/.KeyStitch.install.$uid.$$"
sudo ditto "$base/KeyStitch.app" "$staged"
sudo chown -R root:wheel "$staged"
if [ -e "$app" ]; then sudo mv "$app" "$app.backup.$(date +%s)"; fi
sudo mv "$staged" "$app"
sudo launchctl bootstrap system "$helper_plist"
# Keep the user launch template in the product directory until activation.
mkdir -p "$HOME/Library/Application Support/KeyStitch"
install -m644 "$scratch/agent.plist" "$HOME/Library/Application Support/KeyStitch/com.keystitch.agent.plist"
open -na "$app" --args --request-permissions
echo 'Installed KeyStitch. Grant requested permissions, then run agent-control.sh start.'
