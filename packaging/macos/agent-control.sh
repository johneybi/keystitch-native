#!/bin/sh
set -eu
label=com.keystitch.agent
uid=$(id -u)
plist="$HOME/Library/LaunchAgents/$label.plist"
template="$HOME/Library/Application Support/KeyStitch/$label.plist"
case "${1:-}" in
 start)
    /Applications/KeyStitch.app/Contents/MacOS/keystitch-agent --check-permissions || { echo 'Grant KeyStitch Accessibility and Input Monitoring first.' >&2; exit 2; }
    mkdir -p "$HOME/Library/LaunchAgents"
    install -m644 "$template" "$plist"
    if ! launchctl print "gui/$uid/$label" >/dev/null 2>&1; then launchctl bootstrap "gui/$uid" "$plist"; else launchctl kickstart "gui/$uid/$label"; fi
    ;;
 stop)
    if launchctl print "gui/$uid/$label" >/dev/null 2>&1; then launchctl bootout "gui/$uid/$label"; fi
    [ ! -e "$plist" ] || rm "$plist"
    ;;
 status) launchctl print "gui/$uid/$label" ;;
 *) echo 'Usage: agent-control.sh start|stop|status' >&2; exit 2 ;;
esac
