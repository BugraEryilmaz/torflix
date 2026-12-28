#!/bin/sh
# Builds libmpv 0.42.0 for macOS with Torflix's --wid embedding patch into
# target/libmpv-mac. Upstream mpv ignores --wid on macOS and always opens its
# own window. Dependencies come from Homebrew: `brew install meson ninja
# pkgconf` plus the libraries of the mpv formula (`brew install --only-dependencies mpv`).
# Extra arguments go to `meson setup`, e.g. -Dswift-flags=... for local
# toolchain workarounds.
set -eu

version=0.42.0
sha256=bcfebbfa2b65a6d88dc97ea18117831072373e38b5785a2afb874ed4df5070dd
root=$(cd "$(dirname "$0")/../.." && pwd)
work="${TORFLIX_MPV_WORK:-$root/target/mpv-build}"
prefix="${TORFLIX_MPV_PREFIX:-$root/target/libmpv-mac}"

mkdir -p "$work"
cd "$work"
archive="mpv-$version.tar.gz"
if [ ! -f "$archive" ]; then
    curl -fL "https://github.com/mpv-player/mpv/archive/refs/tags/v$version.tar.gz" -o "$archive.part"
    mv "$archive.part" "$archive"
fi
echo "$sha256  $archive" | shasum -a 256 -c -

rm -rf "mpv-$version"
tar -xzf "$archive"
cd "mpv-$version"
patch -p1 < "$root/tools/mpv-macos/wid-embedding.patch"
# 0.42.0 disposes of an audio unit twice when it fails to start.
patch -p1 < "$root/tools/mpv-macos/audio-unit.patch"

meson setup build \
    --prefix="$prefix" \
    --buildtype=release \
    -Dlibmpv=true \
    -Dcplayer=false \
    -Dswift-build=enabled \
    -Dcocoa=enabled \
    -Dvulkan=enabled \
    -Dvideotoolbox-pl=enabled \
    -Dmacos-cocoa-cb=disabled \
    -Dgl-cocoa=disabled \
    -Dmanpage-build=disabled \
    -Dhtml-build=disabled \
    "$@"
meson compile -C build
meson install -C build

otool -L "$prefix/lib/libmpv.2.dylib" | head -n 3
echo "Build Torflix with LIBRARY_PATH=$prefix/lib"
