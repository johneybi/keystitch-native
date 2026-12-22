#!/bin/sh
set -eu
cd "$(dirname "$0")"
daemon='/Library/Application Support/org.pqrs/Karabiner-DriverKit-VirtualHIDDevice/Applications/Karabiner-VirtualHIDDevice-Daemon.app/Contents/MacOS/Karabiner-VirtualHIDDevice-Daemon'
socket='/Library/Application Support/org.pqrs/tmp/rootonly/karabiner_virtual_hid_device_service.sock'
if [ "$(id -u)" != 0 ]; then
    echo 'Requires administrator authorization' >&2
    exit 3
fi
if [ "$#" -lt 1 ]; then
    echo 'Provide an explicit vhid-poc operation' >&2
    exit 2
fi
# Reuse a running official daemon or a process already listening on its socket.
# A newly started job owns only its child PID.
if /usr/bin/pgrep -f '^/Library/Application Support/org[.]pqrs/Karabiner-DriverKit-VirtualHIDDevice/Applications/Karabiner-VirtualHIDDevice-Daemon[.]app/Contents/MacOS/Karabiner-VirtualHIDDevice-Daemon$' >/dev/null ||
   /usr/sbin/lsof -n -U -a -c Karabiner 2>/dev/null | /usr/bin/grep -F "$socket" >/dev/null; then
    echo 'Using existing Virtual HID daemon'
    exec ./vhid-poc-session "$@"
fi
logdir="$(/usr/bin/mktemp -d /private/tmp/keystitch-vhid-probe.XXXXXXXX)"
"$daemon" > "$logdir/daemon.log" 2>&1 &
daemon_pid=$!
cleanup() {
    /bin/kill -TERM "$daemon_pid" 2>/dev/null || true
    wait "$daemon_pid" 2>/dev/null || true
    echo "Temporary daemon stopped (PID $daemon_pid)"
    /usr/bin/tail -n 25 "$logdir/daemon.log" 2>/dev/null || true
}
trap cleanup EXIT
trap 'exit 130' INT TERM
echo "Started temporary official daemon (PID $daemon_pid)"
./vhid-poc-session "$@"
