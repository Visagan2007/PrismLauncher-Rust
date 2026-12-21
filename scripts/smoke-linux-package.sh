#!/bin/bash
set -euo pipefail
if [[ $# != 3 || $(uname -s) != Linux ]]; then
    echo "Usage on Linux: $0 OUTPUT_DIRECTORY VERSION ARCH" >&2
    exit 2
fi
output=$(realpath "$1")
version=$2
arch=$3
base="PrismLauncher-Rust-linux-$arch"
image="PrismLauncher-Rust-$version-$arch.AppImage"
id=io.github.visagan2007.prismlauncherrust
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

verify_install() {
    local prefix=$1
    test -x "$prefix/bin/prism-rust"
    test "$( "$prefix/bin/prism-rust" --version | awk 'NR == 1 {print $NF}' )" = "$version"
    desktop-file-validate "$prefix/share/applications/$id.desktop"
    appstreamcli validate --no-net "$prefix/share/metainfo/$id.metainfo.xml"
    test -s "$prefix/share/icons/hicolor/256x256/apps/$id.png"
    test -s "$prefix/share/mime/packages/$id.xml"
    test -s "$prefix/share/man/man1/prism-rust.1"
    grep -Fq 'x-scheme-handler/modrinth;' "$prefix/share/applications/$id.desktop"
    grep -Fq 'Exec=prism-rust %U' "$prefix/share/applications/$id.desktop"
}

tar -xzf "$output/$base-portable.tar.gz" -C "$stage"
test -f "$stage/$base-portable/portable.txt"
verify_install "$stage/$base-portable"
dpkg-deb -x "$output/$base.deb" "$stage/deb"
verify_install "$stage/deb/usr"
case "$arch" in x86_64) debarch=amd64 ;; aarch64) debarch=arm64 ;; *) exit 2 ;; esac
test "$(dpkg-deb -f "$output/$base.deb" Architecture)" = "$debarch"
grep -Fq 'libxkbcommon-x11-0' <<< "$(dpkg-deb -f "$output/$base.deb" Depends)"

test -x "$output/$image"
test "$(APPIMAGE_EXTRACT_AND_RUN=1 "$output/$image" --version | awk 'NR == 1 {print $NF}')" = "$version"
(
    cd "$stage"
    "$output/$image" --appimage-extract >/dev/null
)
appdir="$stage/squashfs-root"
verify_install "$appdir/usr"
test -x "$appdir/AppRun"
for library in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
    test -s "$appdir/usr/lib/$library"
done
for package in libxkbcommon0 libxkbcommon-x11-0 libxcb-xkb1; do
    test -s "$appdir/usr/share/doc/$package/copyright"
done
for binary in "$appdir/usr/bin/prism-rust" "$appdir/usr/lib/"*.so.*; do
    glibc=$(readelf --wide --version-info "$binary" |
        grep -Eo 'GLIBC_[0-9]+(\.[0-9]+)+' | cut -d_ -f2 | sort -V | tail -n1)
    if [[ -z "$glibc" || "$(printf '%s\n' "$glibc" 2.35 | sort -V | tail -n1)" != 2.35 ]]; then
        echo "$binary requires glibc $glibc; expected at most 2.35." >&2
        exit 1
    fi
done

# Exercise the graphical X11 startup path, including the dlopen calls that
# --version never reaches. Use a fresh profile and a private virtual display.
mkdir -p "$stage/home"
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u LD_LIBRARY_PATH -u LD_PRELOAD \
    HOME="$stage/home" LIBGL_ALWAYS_SOFTWARE=1 APPIMAGE="$output/$image" \
    xvfb-run -a bash -eu -c '
        appdir=$1
        stage=$2
        LD_DEBUG=libs "$appdir/AppRun" --dir "$stage/gui-data" >"$stage/gui.log" 2>&1 &
        pid=$!
        trap '\''kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true'\'' EXIT
        for attempt in {1..30}; do
            if ! kill -0 "$pid" 2>/dev/null; then
                tail -n 100 "$stage/gui.log" >&2
                exit 1
            fi
            if xdotool search --all --onlyvisible --pid "$pid" --name "." >/dev/null 2>&1; then
                for library in libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
                    grep -F "calling init:" "$stage/gui.log" | grep -F "$appdir/usr/" | grep -F "/$library" >/dev/null
                done
                exit 0
            fi
            sleep 1
        done
        tail -n 100 "$stage/gui.log" >&2
        echo "The AppImage did not display a window" >&2
        exit 1
    ' bash "$appdir" "$stage"

cmp "$output/$image" "$output/$base.AppImage"
grep -aFq "Filename: $image" "$output/$image.zsync"
grep -aFq "Filename: $base.AppImage" "$output/$base.AppImage.zsync"
github_repo=${GITHUB_REPOSITORY:-Visagan2007/PrismLauncher-Rust}
test "$( "$output/$image" --appimage-updateinformation )" = "gh-releases-zsync|${github_repo%/*}|${github_repo#*/}|latest|PrismLauncher-Rust-*.*.*-$arch.AppImage.zsync"
