#!/bin/sh
set -eu

if [ "$#" -ne 1 ] || [ "$(uname -s)" != Linux ]; then
    echo "Usage on Linux: $0 OUTPUT_DIRECTORY" >&2
    exit 2
fi

repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
mkdir -p "$1"
output=$(CDPATH= cd -- "$1" && pwd)
id=io.github.visagan2007.prismlauncherrust
manifest="$repo/packaging/flatpak/$id.yml"
arch=$(flatpak --default-arch)
version=$(python3 -c 'import sys, tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["package"]["version"])' "$repo/Cargo.toml")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Stage only build inputs. Local dependency patches under vendor are separate
# from the crates.io sources Cargo verifies against the lockfile.
mkdir "$work/source"
cp -R "$repo/assets" "$repo/src" "$repo/vendor" "$work/source/"
cp "$repo/Cargo.toml" "$repo/Cargo.lock" "$repo/build.rs" \
    "$repo/LICENSE" "$repo/UPSTREAM-NOTICES.md" "$repo/README.md" "$work/source/"
mkdir -p "$work/source/packaging" "$work/source/scripts" "$work/source/.cargo"
cp -R "$repo/packaging/linux" "$work/source/packaging/"
cp "$repo/scripts/install-linux.sh" "$work/source/scripts/"
printf '%s\n' "$version" > "$work/source/package-version"
(
    cd "$work/source"
    cargo vendor --locked .cargo/vendor > .cargo/config.toml
)

cp "$manifest" "$work/$id.yml"
flatpak-builder --sandbox --disable-rofiles-fuse --state-dir="$work/state" \
    --default-branch=stable --repo="$work/repo" --arch="$arch" \
    "$work/build" "$work/$id.yml"
bundle="PrismLauncher-Rust-$version-$arch.flatpak"
flatpak build-bundle --arch="$arch" --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    "$work/repo" "$work/$bundle" "$id" stable
mv -f "$work/$bundle" "$output/$bundle"
printf '%s\n' "$output/$bundle"
