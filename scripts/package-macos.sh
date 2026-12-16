#!/bin/sh
set -eu

if [ "$#" -ne 3 ] || [ "$(uname -s)" != Darwin ]; then
    printf '%s\n' "Usage on macOS: $0 BINARY VERSION OUTPUT_BASENAME" >&2
    exit 2
fi

launcher=$1
version=$2
output=$3
scripts=$(cd "$(dirname "$0")" && pwd)
umask 077
stage=$(mktemp -d "${TMPDIR:-/tmp}/prism-macos-package.XXXXXX")
signing_keychain=
cleanup() {
    if [ -n "$signing_keychain" ]; then
        security delete-keychain "$signing_keychain" >/dev/null 2>&1 || true
    fi
    rm -rf "$stage"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

if [ -n "${PRISM_MACOS_CERTIFICATE_BASE64:-}${PRISM_MACOS_CERTIFICATE_PASSWORD:-}${PRISM_MACOS_SIGN_IDENTITY:-}${PRISM_MACOS_NOTARY_APPLE_ID:-}${PRISM_MACOS_NOTARY_TEAM_ID:-}${PRISM_MACOS_NOTARY_PASSWORD:-}" ]; then
    : "${PRISM_MACOS_CERTIFICATE_BASE64:?Configure the base64 Developer ID certificate}"
    : "${PRISM_MACOS_SIGN_IDENTITY:?Configure the Developer ID signing identity}"
    : "${PRISM_MACOS_NOTARY_APPLE_ID:?Configure the notarization Apple ID}"
    : "${PRISM_MACOS_NOTARY_TEAM_ID:?Configure the notarization team ID}"
    : "${PRISM_MACOS_NOTARY_PASSWORD:?Configure the notarization app-specific password}"
    signing_keychain="$stage/signing.keychain-db"
    keychain_password=$(openssl rand -hex 24)
    printf '%s' "$PRISM_MACOS_CERTIFICATE_BASE64" | base64 -D > "$stage/identity.p12"
    security create-keychain -p "$keychain_password" "$signing_keychain"
    security unlock-keychain -p "$keychain_password" "$signing_keychain"
    security import "$stage/identity.p12" -k "$signing_keychain" \
        -P "${PRISM_MACOS_CERTIFICATE_PASSWORD:-}" -T /usr/bin/codesign
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s \
        -k "$keychain_password" "$signing_keychain" >/dev/null
    export PRISM_MACOS_SIGN_IDENTITY
    export PRISM_MACOS_SIGN_KEYCHAIN="$signing_keychain"
else
    printf '%s\n' "Building an ad-hoc-signed macOS bundle. Developer ID credentials are absent." >&2
fi

notarize() {
    if ! xcrun notarytool submit "$1" --wait --timeout 20m --output-format json \
        --apple-id "$PRISM_MACOS_NOTARY_APPLE_ID" \
        --team-id "$PRISM_MACOS_NOTARY_TEAM_ID" \
        --password "$PRISM_MACOS_NOTARY_PASSWORD" > "$stage/notary-result.json"; then
        cat "$stage/notary-result.json" >&2
        exit 1
    fi
    if [ "$(plutil -extract status raw -o - "$stage/notary-result.json")" != Accepted ]; then
        printf '%s\n' "Apple notarization did not accept $(basename "$1")." >&2
        cat "$stage/notary-result.json" >&2
        exit 1
    fi
}

bundle=$(sh "$scripts/bundle-macos.sh" --binary "$launcher" --version "$version")
archive="$stage/Prism Launcher (Rust).zip"
disk="$stage/Prism Launcher (Rust).dmg"
if [ -n "$signing_keychain" ]; then
    ditto -c -k --sequesterRsrc --keepParent "$bundle" "$stage/notarize-app.zip"
    notarize "$stage/notarize-app.zip"
    xcrun stapler staple "$bundle"
    xcrun stapler validate "$bundle"
fi
ditto -c -k --sequesterRsrc --keepParent "$bundle" "$archive"

mkdir "$stage/disk"
ditto "$bundle" "$stage/disk/$(basename "$bundle")"
ln -s /Applications "$stage/disk/Applications"
hdiutil create -fs HFS+ -format UDZO -volname "Prism Launcher (Rust)" -srcfolder "$stage/disk" "$disk"
if [ -n "$signing_keychain" ]; then
    codesign --force --timestamp --keychain "$signing_keychain" --sign "$PRISM_MACOS_SIGN_IDENTITY" "$disk"
    codesign --verify --strict "$disk"
    notarize "$disk"
    xcrun stapler staple "$disk"
    xcrun stapler validate "$disk"
fi

mkdir -p "$(dirname "$output")"
mv -f "$archive" "$output.zip"
mv -f "$disk" "$output.dmg"
printf '%s\n' "$output.zip" "$output.dmg"
