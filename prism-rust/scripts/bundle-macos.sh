#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
profile=release
app_name='Prism Rust'
bundle_id=local.prism-rust.launcher
case "${1:-}" in
    "") ;;
    --debug)
        profile=debug
        app_name='Prism Rust Debug'
        bundle_id=local.prism-rust.launcher.debug
        ;;
    *) printf '%s\n' "Usage: $0 [--debug]" >&2; exit 2 ;;
esac

if [ "$(uname -s)" != Darwin ]; then
    printf '%s\n' 'This bundle script runs on macOS.' >&2
    exit 2
fi

cargo_bin=${CARGO:-cargo}
if ! command -v "$cargo_bin" >/dev/null 2>&1; then
    cargo_bin="$HOME/.cargo/bin/cargo"
fi
export CARGO_TARGET_DIR="$PWD/target"
if [ "$profile" = release ]; then
    "$cargo_bin" build --locked --release
else
    "$cargo_bin" build --locked
fi

executable="$CARGO_TARGET_DIR/$profile/prism-rust"
version=$("$executable" --version | awk '{print $NF}')
bundle="$CARGO_TARGET_DIR/$profile/bundle/macos/$app_name.app"

icon_dir=$(mktemp -d "${TMPDIR:-/tmp}/prism-rust-icon.XXXXXX")
trap 'rm -rf "$icon_dir"' EXIT
iconset="$icon_dir/AppIcon.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
    double_size=$((size * 2))
    sips -s format png -z "$size" "$size" assets/app-icon.svg \
        --out "$iconset/icon_${size}x${size}.png" >/dev/null
    sips -s format png -z "$double_size" "$double_size" assets/app-icon.svg \
        --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$icon_dir/AppIcon.icns"

mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
install -m 755 "$executable" "$bundle/Contents/MacOS/prism-rust"
install -m 644 "$icon_dir/AppIcon.icns" "$bundle/Contents/Resources/AppIcon.icns"
cat > "$bundle/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleDisplayName</key><string>$app_name</string>
    <key>CFBundleExecutable</key><string>prism-rust</string>
    <key>CFBundleIconFile</key><string>AppIcon.icns</string>
    <key>CFBundleIdentifier</key><string>$bundle_id</string>
    <key>CFBundleName</key><string>$app_name</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$bundle"
printf '%s\n' "$bundle"
