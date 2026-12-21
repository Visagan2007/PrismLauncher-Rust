#!/bin/bash
set -euo pipefail

if [[ $# != 4 || $(uname -s) != Linux ]]; then
    echo "Usage on Linux: $0 BINARY VERSION OUTPUT_DIRECTORY ARCH" >&2
    exit 2
fi
repo_dir=$(cd "$(dirname "$0")/.." && pwd)
binary=$(realpath "$1")
version=$2
output=$(realpath -m "$3")
arch=$4
case "$arch" in
    x86_64)
        debarch=amd64
        tool_sha=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
        runtime_sha=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
        ;;
    aarch64)
        debarch=arm64
        tool_sha=f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158
        runtime_sha=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
        ;;
    *) echo "Unsupported Linux architecture: $arch" >&2; exit 2 ;;
esac
[[ "$(uname -m)" == "$arch" ]] || { echo "Use a native $arch packaging host" >&2; exit 2; }
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.+-]+)?$ ]] || { echo "Invalid version" >&2; exit 2; }
test -x "$binary"
version_output=$("$binary" --version)
[[ "$(awk 'NR == 1 {print $NF}' <<< "$version_output")" == "$version" ]]
mkdir -p "$output"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
id=io.github.visagan2007.prismlauncherrust
base="PrismLauncher-Rust-linux-$arch"
image="PrismLauncher-Rust-$version-$arch.AppImage"

# A relocatable directory with its own data root.
portable="$stage/$base-portable"
sh "$repo_dir/scripts/install-linux.sh" "$binary" "$version" / "$portable"
touch "$portable/portable.txt"
tar --sort=name --owner=0 --group=0 --numeric-owner -C "$stage" -cf - "$base-portable" |
    gzip -n > "$output/$base-portable.tar.gz"

# A native Debian/Ubuntu package with normal desktop and MIME integration.
deb="$stage/deb"
sh "$repo_dir/scripts/install-linux.sh" "$binary" "$version" /usr "$deb"
mkdir -p "$deb/DEBIAN"
deb_core=${version%%+*}
deb_version=${deb_core/-/\~}${version#"$deb_core"}
cat > "$deb/DEBIAN/control" <<EOF
Package: prism-launcher-rust
Version: $deb_version
Section: games
Priority: optional
Architecture: $debarch
Maintainer: Prism Launcher (Rust) contributors
Installed-Size: $(du -sk "$deb/usr" | cut -f1)
Depends: libc6 (>= 2.35), libgcc-s1, libgl1, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libxcursor1, libxi6, libxrandr2, libwayland-client0, shared-mime-info
Recommends: xdg-utils, xdg-desktop-portal
Homepage: https://github.com/Visagan2007/PrismLauncher-Rust
Description: Minecraft instance manager written in Rust
 Create and manage independent Minecraft installations, accounts and modpacks.
EOF
dpkg-deb --root-owner-group --build "$deb" "$output/$base.deb"

# The AppImage is independent of the native package and keeps its data in
# the user's normal data directory unless the user chooses a portable root.
appdir="$stage/PrismRust.AppDir"
sh "$repo_dir/scripts/install-linux.sh" "$binary" "$version" /usr "$appdir"
install -m755 "$repo_dir/packaging/linux/AppRun" "$appdir/AppRun"
# Winit loads these XKB libraries dynamically, so ldd on the executable
# cannot discover them. Keep the matching XKB implementation and extension
# together; the host provides glibc, the core X11 libraries and GPU drivers.
multiarch=$(gcc -print-multiarch)
mkdir -p "$appdir/usr/lib"
for library in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
    install -m755 "/usr/lib/$multiarch/$library" "$appdir/usr/lib/$library"
    patchelf --set-rpath '$ORIGIN' "$appdir/usr/lib/$library"
done
# Restrict library lookup to the launcher so Java and other child processes
# keep using their own system libraries.
patchelf --set-rpath '$ORIGIN/../lib' "$appdir/usr/bin/prism-rust"
for package in libxkbcommon0 libxkbcommon-x11-0 libxcb-xkb1; do
    install -Dm644 "/usr/share/doc/$package/copyright" "$appdir/usr/share/doc/$package/copyright"
done
ln -s "usr/share/applications/$id.desktop" "$appdir/$id.desktop"
ln -s "usr/share/icons/hicolor/256x256/apps/$id.png" "$appdir/$id.png"
ln -s "$id.png" "$appdir/.DirIcon"
desktop-file-validate "$appdir/$id.desktop"
appstreamcli validate --no-net "$appdir/usr/share/metainfo/$id.metainfo.xml"

fetch_verified() {
    local url=$1 path=$2 hash=$3
    curl --fail --location --retry 3 --connect-timeout 15 --max-time 120 --silent --show-error "$url" --output "$path"
    printf '%s  %s\n' "$hash" "$path" | sha256sum -c -
}

# Versioned upstream tooling and runtime are pinned by release SHA-256.
tool="$stage/appimagetool.AppImage"
runtime="$stage/runtime"
fetch_verified "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-$arch.AppImage" "$tool" "$tool_sha"
fetch_verified "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-$arch" "$runtime" "$runtime_sha"
chmod +x "$tool"
github_repo=${GITHUB_REPOSITORY:-Visagan2007/PrismLauncher-Rust}
[[ "$github_repo" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]]
update_info="gh-releases-zsync|${github_repo%/*}|${github_repo#*/}|latest|PrismLauncher-Rust-*.*.*-$arch.AppImage.zsync"
(
    cd "$output"
    ARCH="$arch" VERSION="$version" APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --runtime-file "$runtime" -u "$update_info" "$appdir" "$image"
    # Some tool builds invoke an external zsyncmake. Generate the same
    # descriptor explicitly if appimagetool did not do so.
    if [[ ! -s "$image.zsync" ]]; then
        zsyncmake -u "$image" -o "$image.zsync" "$image"
    fi
    test -s "$image.zsync"
    # v0.7.2 and older launchers look for the unversioned Linux-specific name.
    # Publish the same bytes under that name, with a matching zsync descriptor.
    cp "$image" "$base.AppImage"
    zsyncmake -u "$base.AppImage" -o "$base.AppImage.zsync" "$base.AppImage"
    test -s "$base.AppImage.zsync"
)
printf '%s\n' "$output/$base-portable.tar.gz" "$output/$base.deb" "$output/$image" "$output/$image.zsync" "$output/$base.AppImage" "$output/$base.AppImage.zsync"
