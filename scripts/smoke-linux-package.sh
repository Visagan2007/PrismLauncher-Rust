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

test -x "$output/$base.AppImage"
test "$(APPIMAGE_EXTRACT_AND_RUN=1 "$output/$base.AppImage" --version | awk 'NR == 1 {print $NF}')" = "$version"
(
    cd "$stage"
    "$output/$base.AppImage" --appimage-extract >/dev/null
)
verify_install "$stage/squashfs-root/usr"
test -x "$stage/squashfs-root/AppRun"
grep -aFq "Filename: $base.AppImage" "$output/$base.AppImage.zsync"
github_repo=${GITHUB_REPOSITORY:-Visagan2007/PrismLauncher-Rust}
test "$( "$output/$base.AppImage" --appimage-updateinformation )" = "gh-releases-zsync|${github_repo%/*}|${github_repo#*/}|latest|$base.AppImage.zsync"
