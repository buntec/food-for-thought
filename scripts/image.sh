#!/usr/bin/env bash
# From the repository root, pass a verified native Linux archive.
set -euo pipefail
archive=${1:?expected Linux archive}
name=$(basename "$archive" .tar.gz)
[[ $name =~ ^fft-v([0-9]+\.[0-9]+\.[0-9]+)-linux-(arm64|x86_64)$ ]]
version=${BASH_REMATCH[1]}
arch=${BASH_REMATCH[2]}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/package" "$work/volumes/config/plugins" "$work/volumes/data"
chmod 700 "$work/volumes/data" "$work/volumes/config"
cp docker/config.toml "$work/volumes/config/"
tar -xzf "$archive" -C "$work/package" --strip-components=1
docker build --platform "linux/${arch/x86_64/amd64}" -t "fft:$version" -f docker/Dockerfile "$work"
