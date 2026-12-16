#!/bin/sh
set -eu

caller_dir=$PWD
cd "$(dirname "$0")/.."

usage() {
    printf '%s\n' "Usage: $0 [--debug] [--binary PATH] [--version VERSION]" >&2
    exit 2
}

profile=release
app_name='Prism Launcher (Rust)'
bundle_id=local.prism-rust.launcher
executable=
version=

while [ "$#" -gt 0 ]; do
    case "$1" in
        --debug)
            profile=debug
            app_name='Prism Launcher (Rust) Debug'
            bundle_id=local.prism-rust.launcher.debug
            ;;
        --binary)
            [ "$#" -ge 2 ] || usage
            executable=$2
            shift
            ;;
        --version)
            [ "$#" -ge 2 ] || usage
            version=$2
            shift
            ;;
        *)
            usage
            ;;
    esac
    shift
done

if [ "$(uname -s)" != Darwin ]; then
    printf '%s\n' 'This bundle script runs on macOS.' >&2
    exit 2
fi

export CARGO_TARGET_DIR="$PWD/target"
if [ -n "$executable" ]; then
    case "$executable" in
        /*) ;;
        *) executable="$caller_dir/$executable" ;;
    esac
else
    cargo_bin=${CARGO:-cargo}
    if [ -z "${CARGO:-}" ] && ! command -v cargo >/dev/null 2>&1; then
        cargo_bin="$HOME/.cargo/bin/cargo"
    fi
    if ! command -v "$cargo_bin" >/dev/null 2>&1; then
        printf '%s\n' "Could not find Cargo: $cargo_bin" >&2
        exit 1
    fi
    if [ "$profile" = release ]; then
        "$cargo_bin" build --locked --release >&2
    else
        "$cargo_bin" build --locked >&2
    fi
    executable="$CARGO_TARGET_DIR/$profile/PrismLauncher-Rust"
fi

if [ ! -x "$executable" ]; then
    printf '%s\n' "Executable not found or not executable at $executable" >&2
    exit 1
fi

if [ -z "$version" ]; then
    version_output=$("$executable" --version)
    version=$(printf '%s\n' "$version_output" | awk 'NR == 1 { print $NF }')
fi
if ! printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$'; then
    printf '%s\n' "Invalid launcher version: $version" >&2
    exit 1
fi
bundle_version=${version%%[-+]*}

icon_src="assets/app-icon.svg"
if [ ! -f "$icon_src" ]; then
    printf '%s\n' "Icon source not found at $icon_src" >&2
    exit 1
fi

tmp_base=${TMPDIR:-/tmp}
tmp_base=${tmp_base%/}
icon_dir=$(mktemp -d "$tmp_base/prism-rust-icon.XXXXXX")
cleanup() {
    rm -rf "$icon_dir"
}
trap cleanup EXIT
trap 'trap - EXIT; cleanup; exit 130' INT
trap 'trap - EXIT; cleanup; exit 143' TERM
trap 'trap - EXIT; cleanup; exit 129' HUP

iconset="$icon_dir/AppIcon.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
    double_size=$((size * 2))
    sips -s format png -z "$size" "$size" "$icon_src" \
        --out "$iconset/icon_${size}x${size}.png" >/dev/null
    sips -s format png -z "$double_size" "$double_size" "$icon_src" \
        --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$icon_dir/AppIcon.icns"

bundle="$CARGO_TARGET_DIR/$profile/bundle/macos/$app_name.app"
rm -rf "$bundle"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
install -m 755 "$executable" "$bundle/Contents/MacOS/prism-rust"
install -m 644 "$icon_dir/AppIcon.icns" "$bundle/Contents/Resources/AppIcon.icns"
install -m 644 LICENSE UPSTREAM-NOTICES.md "$bundle/Contents/Resources/"

cat > "$bundle/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleDisplayName</key><string>$app_name</string>
    <key>CFBundleExecutable</key><string>prism-rust</string>
    <key>CFBundleIconFile</key><string>AppIcon.icns</string>
    <key>CFBundleIconName</key><string>AppIcon</string>
    <key>CFBundleIdentifier</key><string>$bundle_id</string>
    <key>CFBundleName</key><string>$app_name</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$bundle_version</string>
    <key>CFBundleVersion</key><string>$bundle_version</string>
    <key>NSCameraUsageDescription</key><string>A Minecraft mod is requesting access to your camera.</string>
    <key>NSMicrophoneUsageDescription</key><string>A Minecraft mod is requesting access to your microphone.</string>
    <key>NSDownloadsFolderUsageDescription</key><string>$app_name uses your Downloads folder to import modpacks and find manually downloaded mods.</string>
    <key>NSLocalNetworkUsageDescription</key><string>Minecraft uses your local network to find and connect to LAN servers.</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeExtensions</key><array><string>zip</string><string>mrpack</string></array>
            <key>CFBundleTypeName</key><string>Prism instance archive</string>
            <key>CFBundleTypeRole</key><string>Viewer</string>
            <key>LSHandlerRank</key><string>Alternate</string>
        </dict>
    </array>
    <key>CFBundleURLTypes</key>
    <array>
        <dict>
            <key>CFBundleURLName</key><string>$bundle_id.import</string>
            <key>CFBundleURLSchemes</key>
            <array>
                <string>prismlauncher</string>
                <string>prism-rust</string>
                <string>modrinth</string>
                <string>curseforge</string>
            </array>
        </dict>
    </array>
</dict>
</plist>
PLIST

xattr -cr "$bundle" 2>/dev/null || true
if [ -n "${PRISM_MACOS_SIGN_IDENTITY:-}" ]; then
    set -- --options runtime --timestamp --entitlements scripts/macos-runtime.entitlements
    if [ -n "${PRISM_MACOS_SIGN_KEYCHAIN:-}" ]; then
        set -- "$@" --keychain "$PRISM_MACOS_SIGN_KEYCHAIN"
    fi
    codesign --force --sign "$PRISM_MACOS_SIGN_IDENTITY" "$@" "$bundle"
else
    codesign --force --sign - "$bundle"
fi
codesign --verify --strict "$bundle"
printf '%s\n' "$bundle"
