#!/usr/bin/env bash
set -euo pipefail
image=${1:?image tag}
work=$(mktemp -d)
name=fft-test-${work##*.}
volumes=(-v "$name-data:/data" -v "$name-config:/config")
cleanup() {
    docker logs "$name" 2>/dev/null || true
    docker rm -f "$name" >/dev/null 2>&1 || true
    docker volume rm "$name-data" "$name-config"
    rm -rf "$work"
}
trap cleanup EXIT
test "$(docker image inspect -f '{{.Config.User}}' "$image")" = 65532:65532
if timeout 30 docker run --name "$name" --rm "${volumes[@]}" "$image" >"$work/log" 2>&1; then exit 1; fi
grep 'set-password' "$work/log"
echo test-password | docker run -i --rm "${volumes[@]}" "$image" set-password
start() {
    docker run -d --name "$name" --health-interval=1s "${volumes[@]}" -p 127.0.0.1::8003 "$image"
    port=$(docker port "$name" 8003/tcp | cut -d: -f2)
    for ((i=0; i<30; i++)); do
        if [[ $(docker inspect -f '{{.State.Health.Status}}' "$name") == healthy ]]; then return; fi
        sleep 1
    done
    docker inspect "$name"
    exit 1
}
stop() {
    docker stop "$name"
    test "$(docker inspect -f '{{.State.ExitCode}}' "$name")" = 0
    docker rm "$name"
}
helper() { docker run --rm -i --user 65532:65532 "${volumes[@]}" busybox:1.37 sh -ec "$1"; }
start
# A running listener still returns 401 if sign-in breaks after startup.
helper 'mv /data/password.phc /data/password.saved'
if docker exec "$name" /opt/fft/fft container-health; then exit 1; fi
helper 'mv /data/password.saved /data/password.phc'
docker exec "$name" /opt/fft/fft container-health
curl -fsS -H 'Host: localhost:8003' "http://127.0.0.1:$port/" >/dev/null
stop
# Substitute a previous installation, keeping the same password and both volumes.
python3 scripts/upgrade.py "$work/fft.sqlite3"
helper 'rm -f /data/fft.sqlite3-wal /data/fft.sqlite3-shm
    cat > /data/fft.sqlite3
    echo "-- retained" > /config/plugins/test.lua
    sed -i "s|http://localhost:8003|https://reader.example.ts.net:8003|" /config/config.toml' < "$work/fft.sqlite3"
for _ in 1 2; do
    start
    bash scripts/check-login.sh "$port" reader.example.ts.net:8003
    stop
done
# shellcheck disable=SC2016 # Evaluate ls inside the helper container.
helper 'test -s /config/plugins/test.lua && test -n "$(ls /data/backups)"'
