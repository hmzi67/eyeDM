#!/bin/bash
# Builds tools/ffmpeg from the project's own source with only what join.rs asks of it: it reads
# and writes files, and does not go online. For this Mac's processor, or with "windows" on
# Linux with mingw-w64 tools/ffmpeg.exe. docs/VIDEO.md says what for.
set -euo pipefail
cd "$(dirname "$0")/.."
version=9.1
sha=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
out="$PWD/tools"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"
src="$out/ffmpeg-$version.tar.xz"
[ -f "$src" ] || curl -fsSL --retry 3 -o "$src" "https://ffmpeg.org/releases/ffmpeg-$version.tar.xz"
grep -q "$sha" scripts/ffmpeg-licence.txt
echo "$sha  $src" | shasum -a 256 -c -
tar -xf "$src" -C "$work"
cd "$work/ffmpeg-$version"

if [ "${1:-}" = windows ]; then
    exe=ffmpeg.exe
    cross=x86_64-w64-mingw32-
    set -- --target-os=mingw32 --arch=x86_64 --enable-cross-compile --cross-prefix=$cross \
        --extra-ldflags=-static
    jobs=$(nproc)
else
    exe=ffmpeg
    cross=
    export MACOSX_DEPLOYMENT_TARGET=14.0
    set -- --enable-zlib
    jobs=$(sysctl -n hw.ncpu)
fi
# The decoders only find out what is in a stream; nothing is converted.
./configure "$@" --disable-autodetect --disable-everything --disable-network --disable-doc \
    --disable-debug --disable-ffplay --disable-ffprobe --disable-avdevice --disable-x86asm \
    --enable-protocol=file,pipe --enable-bsfs --enable-parsers \
    --enable-demuxer=mov,matroska,mpegts,flv,avi,wav,ogg,flac,mp3,aac \
    --enable-muxer=mp4,mov,matroska,webm,framecrc \
    --enable-decoder=h264,hevc,av1,vp8,vp9,mpeg4,mpeg2video,aac,aac_latm,mp3,mp2,ac3,eac3,opus,vorbis,flac,alac,pcm_s16le,pcm_s24le \
    >/dev/null
make -s -j"$jobs" "$exe" >"$work/log" 2>&1 || { tail -40 "$work/log" >&2; exit 1; }
${cross}strip "$exe"
if [ "$exe" = ffmpeg ]; then
    if otool -L ffmpeg | tail -n +2 | grep -vE '^\s+(/usr/lib|/System)/'; then
        echo "it needs more than macOS has" >&2
        exit 1
    fi
    otool -l ffmpeg | grep -q "minos $MACOSX_DEPLOYMENT_TARGET"
    ./ffmpeg -hide_banner -L | grep -q 'Lesser General Public'
elif ${cross}objdump -p ffmpeg.exe | grep 'DLL Name' | grep -iE 'libgcc|winpthread|zlib|libstdc'; then
    echo "it needs more than Windows has" >&2
    exit 1
fi
cp "$exe" "$out/$exe"
ls -l "$out/$exe"
