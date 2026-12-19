#!/bin/sh
set -eu

# Install into a package staging root or a conventional Linux prefix.
# No desktop defaults or running user sessions are modified.
repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
if [ "$#" -ne 4 ]; then
    echo "Usage: $0 BINARY VERSION PREFIX DESTDIR" >&2
    exit 2
fi
binary=$1
version=$2
prefix=$3
destdir=$4
case "$prefix" in /*) ;; *) echo "PREFIX must be absolute" >&2; exit 2 ;; esac
case "$version" in ""|*[!A-Za-z0-9.+-]*) echo "Invalid version" >&2; exit 2 ;; esac
test -f "$binary"
root="$destdir$prefix"
id=io.github.visagan2007.prismlauncherrust
metadata="$repo/packaging/linux"
install -Dm755 "$binary" "$root/bin/prism-rust"
install -Dm644 "$metadata/$id.desktop" "$root/share/applications/$id.desktop"
install -Dm644 "$metadata/$id.mime.xml" "$root/share/mime/packages/$id.xml"
install -Dm644 "$repo/assets/app-icon.svg" "$root/share/icons/hicolor/scalable/apps/$id.svg"
install -Dm644 "$metadata/prism-rust.1" "$root/share/man/man1/prism-rust.1"
install -Dm644 "$repo/LICENSE" "$root/share/doc/prism-rust/LICENSE"
install -Dm644 "$repo/UPSTREAM-NOTICES.md" "$root/share/doc/prism-rust/UPSTREAM-NOTICES.md"
install -Dm644 "$repo/README.md" "$root/share/doc/prism-rust/README.md"
mkdir -p "$root/share/metainfo"
release_date=$(date -u +%Y-%m-%d)
if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
    release_date=$(date -u -d "@$SOURCE_DATE_EPOCH" +%Y-%m-%d)
fi
sed -e "s/@VERSION@/$version/g" -e "s/@DATE@/$release_date/g" "$metadata/$id.metainfo.xml" > "$root/share/metainfo/$id.metainfo.xml"
chmod 644 "$root/share/metainfo/$id.metainfo.xml"

# The project's existing ICO embeds the original PNGs at useful catalog sizes.
# Extract those PNGs without a rasterizer or an additional artwork dependency.
python3 - "$repo/assets/app-icon.ico" "$root/share/icons/hicolor" "$id" <<'PY'
import pathlib
import struct
import sys

source, destination, app_id = sys.argv[1:]
data = pathlib.Path(source).read_bytes()
reserved, kind, count = struct.unpack_from("<HHH", data)
assert reserved == 0 and kind == 1
sizes = set()
for index in range(count):
    width, height, _, _, _, _, size, offset = struct.unpack_from("<BBBBHHII", data, 6 + index * 16)
    width, height = width or 256, height or 256
    image = data[offset:offset + size]
    if len(image) != size or not image.startswith(b"\x89PNG\r\n\x1a\n"):
        continue
    path = pathlib.Path(destination) / f"{width}x{height}" / "apps" / f"{app_id}.png"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(image)
    path.chmod(0o644)
    sizes.add((width, height))
assert (256, 256) in sizes, "The 256px launcher icon is missing"
PY
