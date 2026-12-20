#!/usr/bin/env bash
# Exercise the HTTP hop from host Serve to the password listener.
set -euo pipefail
base=http://127.0.0.1:${1:?port}/api
# Host and Origin must match the listener's origin, including its port.
host=${2:-reader.example.ts.net}
headers=(-H "Host: $host" -H "Origin: https://$host"
         -H 'X-Forwarded-Proto: https' -H 'Tailscale-User-Login: alice@example.org')
request() { curl --max-time 5 -sS "${headers[@]}" "$@"; }
test "$(request -o /dev/null -w '%{http_code}' "$base/folders")" = 401
test "$(curl -sS --max-time 5 -o /dev/null -w '%{http_code}' "$base/folders")" = 403
cookie=$(request -f -i --data-binary test-password "$base/login" | tr -d '\r' | grep -i '^set-cookie:')
[[ $cookie == *Secure* ]]
cookie=${cookie#*: }
request -f -H "Cookie: ${cookie%%;*}" "$base/folders" | grep 'Before upgrade'
request -f -H "Cookie: ${cookie%%;*}" "$base/feeds" | grep 'example.invalid'
