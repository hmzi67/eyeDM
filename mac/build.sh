#!/bin/bash
# Builds dist/EyeDM.app for this Mac's processor. Needs cargo and Xcode's command line tools.
# Overrides, for trying it out: CARGO_TARGET_DIR, DIST.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
export MACOSX_DEPLOYMENT_TARGET=14.0
# Rust says aarch64 where Apple says arm64.
arch=$(rustc -vV | sed -n "s/^host: aarch64-.*/arm64/p; s/^host: x86_64-.*/x86_64/p")
app="${DIST:-$PWD/dist}/EyeDM.app"
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' Cargo.toml)

# Never a debug build: those protect saved logins with a key that everybody knows.
cargo build --release --locked -p dm-mac -p dm-host
out="$CARGO_TARGET_DIR/release"

rm -rf "$app.new"
mkdir -p "$app.new/Contents/MacOS" "$app.new/Contents/Resources"
xcrun swiftc -O -wmo -swift-version 6 -target "$arch-apple-macos$MACOSX_DEPLOYMENT_TARGET" \
    -import-objc-header mac/eyedm.h mac/App/*.swift "$out/libdm_mac.a" \
    -framework AppKit -framework AVFoundation -framework Security -framework SystemConfiguration \
    -Xlinker -dead_strip -o "$app.new/Contents/MacOS/EyeDM"
strip -x "$app.new/Contents/MacOS/EyeDM"
cp "$out/eyedm-host" "$app.new/Contents/MacOS/"
if [ -x tools/aria2c ]; then
    cp tools/aria2c "$app.new/Contents/MacOS/"
    codesign --force --sign - "$app.new/Contents/MacOS/aria2c"
elif [ -n "${CI:-}" ]; then
    echo "tools/aria2c is missing; scripts/build-aria2.sh makes it" >&2
    exit 1
else
    echo "Without tools/aria2c (scripts/build-aria2.sh) this copy cannot download torrents."
fi
if [ -x tools/ffmpeg ]; then
    cp tools/ffmpeg "$app.new/Contents/MacOS/"
    codesign --force --sign - "$app.new/Contents/MacOS/ffmpeg"
    cp scripts/ffmpeg-licence.txt "$app.new/Contents/Resources/"
elif [ -n "${CI:-}" ]; then
    echo "tools/ffmpeg is missing; scripts/build-ffmpeg.sh makes it" >&2
    exit 1
else
    echo "Without tools/ffmpeg (scripts/build-ffmpeg.sh) this copy cannot join picture and sound."
fi
if ls tools/yt-dlp-*.zip >/dev/null 2>&1; then
    # Stays an archive: see dm-engine/src/mac/bundled.rs.
    cp tools/yt-dlp-*.zip scripts/yt-dlp-licence.txt "$app.new/Contents/Resources/"
elif [ -n "${CI:-}" ]; then
    echo "tools/yt-dlp-VERSION.zip is missing; scripts/get-yt-dlp-mac.sh gets it" >&2
    exit 1
else
    echo "Without yt-dlp (scripts/get-yt-dlp-mac.sh) this copy cannot get videos from streaming sites."
fi
sed "s/VERSION/$version/; s/MINIMUM/$MACOSX_DEPLOYMENT_TARGET/" mac/Info.plist >"$app.new/Contents/Info.plist"
cp LICENSE mac/THIRD-PARTY-LICENSES.txt scripts/aria2-licence.txt mac/brand/*.mov mac/brand/eye-*.png "$app.new/Contents/Resources/"
cp -R extension "$app.new/Contents/Resources/extension"
rm -f "$app.new/Contents/Resources/extension/README.md"

icons="$CARGO_TARGET_DIR/EyeDM.iconset"
rm -rf "$icons" && mkdir "$icons"
for s in 16 32 128 256 512; do
    sips -z $s $s mac/brand/icon.png --out "$icons/icon_${s}x$s.png" >/dev/null
    sips -z $((s * 2)) $((s * 2)) mac/brand/icon.png --out "$icons/icon_${s}x$s@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app.new/Contents/Resources/EyeDM.icns"

# Signed for this Mac only; others will want Apple's notarisation.
codesign --force --sign - "$app.new/Contents/MacOS/eyedm-host"
codesign --force --sign - "$app.new"
codesign --verify --strict "$app.new"
rm -rf "$app"
mv "$app.new" "$app"
echo "$app"
