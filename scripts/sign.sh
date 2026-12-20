#!/usr/bin/env bash
# Sign and notarize the fft in a macOS archive from package.sh, and replace the archive.
#
# Usage: scripts/sign.sh ARCHIVE
#
# Environment, from the secrets of the `release` environment on GitHub:
#   MACOS_CERTIFICATE_P12       base64 of the "Developer ID Application" certificate and key (.p12)
#   MACOS_CERTIFICATE_PASSWORD  the .p12 file's password
#   APPLE_API_KEY_P8            the App Store Connect API key (.p8 file contents)
#   APPLE_API_KEY_ID            its key ID
#   APPLE_API_ISSUER_ID         its issuer ID
set -euo pipefail
archive=${1:?usage: $0 ARCHIVE}
for name in MACOS_CERTIFICATE_P12 MACOS_CERTIFICATE_PASSWORD APPLE_API_KEY_P8 APPLE_API_KEY_ID APPLE_API_ISSUER_ID; do
    if [[ -z ${!name:-} ]]; then
        echo "$name is not set" >&2
        exit 1
    fi
done
umask 077
work=$(mktemp -d)
keychain=$work/signing.keychain-db
trap 'security delete-keychain "$keychain" 2>/dev/null || true; rm -rf "$work"' EXIT

name=$(basename "$archive" .tar.gz)
# Keep the modes of the files that users unpack.
(umask 022; tar -xzf "$archive" -C "$work")
fft=$work/$name/fft
version=$("$fft" --version)

password=$(openssl rand -hex 24)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
printf '%s' "$MACOS_CERTIFICATE_P12" | base64 --decode > "$work/certificate.p12"
security import "$work/certificate.p12" -k "$keychain" -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" > /dev/null
# On macOS 15 codesign needs the keychain on the search list too. Deleting it takes it off again.
searched=()
while read -r path; do searched+=("$path"); done < <(security list-keychains -d user | tr -d '"')
security list-keychains -d user -s "$keychain" ${searched[@]+"${searched[@]}"}
identity=$(security find-identity -p codesigning "$keychain" | awk '/"Developer ID Application: / {print $2; exit}')
if [[ -z $identity ]]; then
    echo "No Developer ID Application identity in MACOS_CERTIFICATE_P12" >&2
    exit 1
fi
codesign --force --options runtime --timestamp --identifier com.github.buntec.fft \
    --keychain "$keychain" --sign "$identity" "$fft"
codesign --verify --strict --verbose=1 "$fft"

printf '%s\n' "$APPLE_API_KEY_P8" > "$work/notary.p8"
key=(--key "$work/notary.p8" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID")
ditto -c -k --keepParent "$fft" "$work/$name.zip"
# Usually minutes, but Apple sometimes takes hours.
xcrun notarytool submit "$work/$name.zip" "${key[@]}" --wait --timeout 3h --output-format json > "$work/result.json" || {
    cat "$work/result.json" >&2
    exit 1
}
read -r id status < <(python3 -I -c 'import json, sys; r = json.load(sys.stdin); print(r["id"], r["status"])' < "$work/result.json")
echo "Notarization of $name: $status ($id)"
if [[ $status != Accepted ]]; then
    xcrun notarytool log "$id" "${key[@]}" >&2
    exit 1
fi
# A program on its own can't carry its ticket, so macOS looks it up online. Check that it finds it.
codesign --verify --strict --check-notarization -R=notarized --verbose=1 "$fft"

# The hardened runtime must not get in the way of fft.
test "$("$fft" --version)" = "$version"
export FFT_CONFIG_DIR=$work/config FFT_DATA_DIR=$work/data
"$fft" list
echo 'return {name="check",api_version=1,hosts={},fetch=function() return {entries={{title="Signed"}}} end}' > "$work/check.lua"
"$fft" plugin test "$work/check.lua" | grep Signed
COPYFILE_DISABLE=1 tar -czf "$work/signed.tar.gz" -C "$work" "$name"
cat "$work/signed.tar.gz" > "$archive"
