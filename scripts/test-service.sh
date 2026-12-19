#!/usr/bin/env bash
# Run on an account without an installed fft service.
set -euo pipefail
work=$(mktemp -d)
case $(uname) in
    Darwin)
        export HOME="$work"
        definition=$HOME/Library/LaunchAgents/com.github.buntec.fft.plist
        if launchctl print "gui/$UID/com.github.buntec.fft" >/dev/null 2>&1; then exit 1; fi ;;
    Linux)
        definition=${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/fft.service
        if systemctl --user cat fft.service >/dev/null 2>&1; then exit 1; fi ;;
    *) exit 1 ;;
esac
test ! -e "$definition"
fft=${1:-target/release/fft}
if [[ $(uname) == Linux ]]; then
    ln -s "$(realpath "$fft")" "$work/fft=stable"
    fft="$work/fft=stable"
fi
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
trap '"$fft" service remove && rm -rf "$work"' EXIT
for state in missing malformed; do
    if [[ $state == malformed ]]; then echo broken > "$FFT_DATA_DIR/password.phc"; fi
    if "$fft" service install 2>"$work/error"; then exit 1; fi
    grep 'fft set-password' "$work/error"
    test ! -e "$definition"
done
echo test-password | "$fft" set-password
if [[ $(uname) == Darwin ]]; then
    log=$HOME/Library/Logs/fft.log
    mkdir -p "$HOME/Library/Logs"
    touch "$work/other"
    chmod 644 "$work/other"
    ln "$work/other" "$log"
    if "$fft" service install 2>"$work/error"; then exit 1; fi
    grep 'hard links' "$work/error"
    test "$(stat -f %Lp "$work/other")" = 644
    test ! -e "$definition"
    unlink "$log"
fi
for attempt in 1 2; do
    if [[ $attempt == 1 ]]; then
        "$fft" service install
    else
        # Keep the previous server draining while the manager replaces it.
        python3 - "$port" "$fft" <<'PYTHON'
import socket, subprocess, sys, time

with socket.create_connection(("127.0.0.1", int(sys.argv[1]))) as client:
    client.sendall(b"GET / HTTP/1.1\r\nHost: reader.")
    time.sleep(0.2)
    subprocess.run([sys.argv[2], "service", "install"], check=True, timeout=35)
    client.settimeout(2)
    assert not client.recv(1)
PYTHON
    fi
    test -s "$definition"
    if [[ $(uname) == Linux ]]; then grep -F "$fft" "$definition"; fi
    curl --retry 12 --retry-connrefused --retry-delay 1 -fsS -H 'Host: reader.example.ts.net' "http://127.0.0.1:$port/" >/dev/null
    bash scripts/check-login.sh "$port"
done
if [[ $(uname) == Darwin ]]; then
    log=$HOME/Library/Logs/fft.log
    test "$(stat -f %Lp "$log")" = 600
    grep listening "$log"
fi
echo 'invalid = true' >> "$FFT_CONFIG_DIR/config.toml"
"$fft" service remove
test ! -e "$definition"
test -s "$FFT_CONFIG_DIR/plugins/test.lua"
test -s "$FFT_DATA_DIR/password.phc"
test -s "$FFT_DATA_DIR/fft.sqlite3"
test -n "$(ls -A "$FFT_DATA_DIR/backups")"
