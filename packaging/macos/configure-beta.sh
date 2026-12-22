#!/bin/sh
set -eu
base=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
config_dir="$HOME/Library/Application Support/KeyStitch"
config="$config_dir/config.toml"
cert="$config_dir/lan-mouse.pem"
ctl="$base/KeyStitch.app/Contents/MacOS/keystitchctl"
mkdir -p "$config_dir"
if [ "${1:-}" = fingerprint ]; then
    exec "$ctl" --config "$config" --cert-path "$cert" fingerprint
fi
[ "$#" -eq 3 ] && [ "$1" = receiver ] || { echo 'Usage: configure-beta.sh fingerprint | receiver <Windows fingerprint> <listen port>' >&2; exit 2; }
peer=$(printf '%s' "$2" | tr '[:upper:]' '[:lower:]')
printf '%s\n' "$peer" | grep -Eq '^([0-9a-f]{2}:){31}[0-9a-f]{2}$' || { echo 'Invalid fingerprint' >&2; exit 2; }
case "$3" in ''|*[!0-9]*) exit 2;; esac
[ "$3" -ge 1 ] && [ "$3" -le 65535 ] || exit 2
if [ -f "$config" ] && grep -q '[^[:space:]]' "$config"; then echo "Existing config preserved: $config" >&2; exit 3; fi
tmp=$(mktemp "$config_dir/.config.XXXXXX")
trap 'rm -f "$tmp"' EXIT
cat > "$tmp" <<CONFIG
port = $3
capture_backend = "macos"
emulation_backend = "macos-vhid-fn-f19"
clipboard_enabled = true
[authorized_fingerprints]
"$peer" = "Windows"
CONFIG
chmod 600 "$tmp"
mv "$tmp" "$config"
"$ctl" --config "$config" --cert-path "$cert" fingerprint
