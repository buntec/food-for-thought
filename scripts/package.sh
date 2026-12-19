#!/usr/bin/env bash
# Run from the repository root after just build.
set -euo pipefail
platform=${1:?expected platform}
case $(uname -s) in
    Darwin)
        test "$platform" = "macos-$(uname -m)"
        vtool -show-build target/release/fft | grep -E 'minos 15[.]0$'
        otool -L target/release/fft | awk 'NR > 1 && $1 !~ /^\/(usr\/lib|System\/Library)\// {print; exit 1}'
        ;;
    Linux)
        arch=$(uname -m)
        test "$platform" = "linux-${arch/aarch64/arm64}"
        ldd target/release/fft
        # Check symbol versions even if a runner gains a newer toolchain.
        readelf --version-info target/release/fft | grep -Eo 'GLIBC_[0-9.]+' | sort -Vu > target/glibc-versions
        echo "Required glibc: $(tail -1 target/glibc-versions)"
        { cat target/glibc-versions; echo GLIBC_2.35; } | sort -VC
        readelf -d target/release/fft | awk '/NEEDED/ && $NF !~ /^\[(lib(c|m|pthread|dl|rt|gcc_s|stdc\+\+)|ld-linux-[^]]+)[.]so[.][0-9]+\]$/ {print; exit 1}'
        ;;
    *) exit 1 ;;
esac
version=$(awk -F '"' '/^version = / {print $2; exit}' Cargo.toml)
commit=$(git rev-parse HEAD)
name=fft-v$version-$platform
mkdir -p target/packages
dist=$PWD/frontend/dist
work=$(mktemp -d "$PWD/target/package.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/$name"
cp target/release/fft LICENSE "$work/$name/"
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$work/$name/"
python3 scripts/notices.py > "$work/$name/THIRD-PARTY.txt"
archive=$work/$name.tar.gz
COPYFILE_DISABLE=1 tar -czf "$archive" -C "$work" "$name"

# Test the actual archive away from the source tree.
mkdir "$work/check"
tar -xzf "$archive" -C "$work/check"
(
    cd "$work/check/$name"
    test -s THIRD-PARTY.txt
    test -s COPYRIGHT-library.html
    test "$(./fft --version)" = "fft $version ($commit)"
    export FFT_CONFIG_DIR=$PWD/config FFT_DATA_DIR=$PWD/data
    ./fft list
    ./fft serve --port 0 >server.log 2>&1 &
    pid=$!
    trap 'kill "$pid" 2>/dev/null || true; wait "$pid" || true' EXIT
    for ((i=0; i<100; i++)); do
        address=$(grep -Eo '127\.0\.0\.1:[0-9]+' server.log | head -1 || true)
        if [[ -n $address ]]; then break; fi
        sleep 0.1
    done
    cat server.log
    test -n "$address"
    curl -fsS --max-time 10 "http://$address/" > index.html
    cmp index.html "$dist/index.html"
    grep -Eo '/assets/[^"]+\.js"' index.html | while read -r path; do
        test -s "$dist${path%\"}"
    done
    for asset in "$dist"/assets/*; do
        [[ -f $asset && $asset != *.gz ]] || continue
        curl -fsS --max-time 10 "http://$address/assets/${asset##*/}" > response
        cmp response "$asset"
    done
)
# Only replace a previous archive once the new one has passed every check.
mv "$archive" target/packages/
