#!/usr/bin/env bash
# Run on an account without an installed fft service.
set -euo pipefail
case $(uname) in
    Darwin)
        definition=$HOME/Library/LaunchAgents/com.github.buntec.fft.plist
        if launchctl print "gui/$UID/com.github.buntec.fft" >/dev/null 2>&1; then exit 1; fi ;;
    Linux)
        definition=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/fft.service
        if systemctl --user cat fft.service >/dev/null 2>&1; then exit 1; fi ;;
    *) exit 1 ;;
esac
test ! -e "$definition"
fft=${1:-target/release/fft}
work=$(mktemp -d)
export FFT_CONFIG_DIR="$work/config & plugins" FFT_DATA_DIR="$work/data %u \$HOME"
mkdir -p "$FFT_CONFIG_DIR/plugins" "$FFT_DATA_DIR"
echo '-- retained' > "$FFT_CONFIG_DIR/plugins/test.lua"
python3 scripts/upgrade.py "$FFT_DATA_DIR/fft.sqlite3"
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
cat > "$FFT_CONFIG_DIR/config.toml" <<CONFIG
[[listeners]]
bind = "127.0.0.1:$port"
auth = "password"
origin = "https://reader.example.ts.net"
CONFIG
echo test-password | "$fft" set-password
trap '"$fft" service remove && rm -rf "$work"' EXIT
for attempt in 1 2; do
    "$fft" service install
    test -s "$definition"
    curl --retry 12 --retry-connrefused --retry-delay 1 -fsS -H 'Host: reader.example.ts.net' "http://127.0.0.1:$port/" >/dev/null
    bash scripts/check-login.sh "$port"
done
echo 'invalid = true' >> "$FFT_CONFIG_DIR/config.toml"
"$fft" service remove
test ! -e "$definition"
test -s "$FFT_CONFIG_DIR/plugins/test.lua"
test -s "$FFT_DATA_DIR/password.phc"
test -s "$FFT_DATA_DIR/fft.sqlite3"
test -n "$(ls -A "$FFT_DATA_DIR/backups")"
