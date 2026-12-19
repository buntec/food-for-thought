#!/usr/bin/env bash
# Exercise the HTTP hop from host Serve to the password listener.
set -euo pipefail
base=http://127.0.0.1:${1:?port}/api
headers=(-H 'Host: reader.example.ts.net' -H 'Origin: https://reader.example.ts.net'
         -H 'X-Forwarded-Proto: https' -H 'Tailscale-User-Login: alice@example.org')
request() { curl --max-time 5 -sS "${headers[@]}" "$@"; }
test "$(request -o /dev/null -w '%{http_code}' "$base/folders")" = 401
test "$(curl -sS --max-time 5 -o /dev/null -w '%{http_code}' "$base/folders")" = 403
cookie=$(request -f -i --data-binary test-password "$base/login" | tr -d '\r' | grep -i '^set-cookie:')
[[ $cookie == *Secure* ]]
cookie=${cookie#*: }
request -f -H "Cookie: ${cookie%%;*}" "$base/folders" | grep 'Before upgrade'
request -f -H "Cookie: ${cookie%%;*}" "$base/feeds" | grep 'example.invalid'
