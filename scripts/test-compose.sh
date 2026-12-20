#!/usr/bin/env bash
# Test the documented first start and volume reuse with an isolated project.
set -euo pipefail
export FFT_VERSION=${1:?version}
work=$(mktemp -d)
project=fft-compose-$(basename "$work" | tr '[:upper:]' '[:lower:]' | tr -cd a-z0-9)
compose() { docker compose -p "$project" -f docker/compose.yaml "$@"; }
cleanup() {
    compose logs fft || true
    compose down -v
    rm -rf "$work"
}
trap cleanup EXIT
api() {
    curl -fsS --max-time 10 --noproxy '*' --ipv4 -H 'Origin: http://localhost:8003' \
        "http://localhost:8003/api/$1" "${@:2}"
}
echo test-password | compose run --rm -T fft set-password
for attempt in 1 2; do
    compose up -d --wait --wait-timeout 90
    id=$(compose ps -q fft)
    test "$(docker inspect -f '{{.HostConfig.Init}}' "$id")" = true
    api login -c "$work/cookies" --data-binary test-password
    if [[ $attempt == 1 ]]; then
        api folders -b "$work/cookies" -H 'Content-Type: application/json' \
            -d '{"name":"Compose library"}'
    fi
    api folders -b "$work/cookies" | grep 'Compose library'
    compose stop
    test "$(docker inspect -f '{{.State.ExitCode}}' "$id")" = 0
    compose down
done
