#!/bin/bash
# Builds tools/aria2c for this Mac's processor from the project's own source, with nothing but
# what macOS brings along. Needs Xcode's command line tools. docs/TORRENTS.md says what for.
set -euo pipefail
cd "$(dirname "$0")/.."
version=1.37.0
sha=60a420ad7085eb616cb6e2bdf0a7206d68ff3d37fb5a956dc44242eb2f79b66b
out="$PWD/tools"
export MACOSX_DEPLOYMENT_TARGET=14.0
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"
src="$out/aria2-$version.tar.xz"
[ -f "$src" ] || curl -fsSL --retry 3 -o "$src" \
    "https://github.com/aria2/aria2/releases/download/release-$version/aria2-$version.tar.xz"
echo "$sha  $src" | shasum -a 256 -c -
tar -xf "$src" -C "$work"
cd "$work/aria2-$version"
./configure --quiet --with-appletls --disable-nls --disable-metalink --disable-websocket \
    --without-gnutls --without-openssl --without-libnettle --without-libgcrypt --without-libgmp \
    --without-libssh2 --without-libcares --without-libxml2 --without-libexpat --without-sqlite3 \
    CXXFLAGS="-O2 -w" CFLAGS="-O2 -w" >/dev/null
make -s -j"$(sysctl -n hw.ncpu)" >/dev/null
strip -x src/aria2c
if otool -L src/aria2c | tail -n +2 | grep -vE '^\s+(/usr/lib|/System)/'; then
    echo "it needs more than macOS has" >&2
    exit 1
fi
otool -l src/aria2c | grep -q "minos $MACOSX_DEPLOYMENT_TARGET"
features=$(src/aria2c --version)
grep -q '^Enabled Features:.*BitTorrent.*HTTPS' <<<"$features"
cp src/aria2c "$out/aria2c"
echo "$out/aria2c"
