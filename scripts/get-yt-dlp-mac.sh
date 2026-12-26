#!/bin/bash
# Puts the yt-dlp for Macs named in scripts/yt-dlp-licence.txt into tools/, as the archive it comes in.
set -euo pipefail
cd "$(dirname "$0")/.."
sha=29148ce37b511c90c7df1972b0c42746b20eef22dfc307224a1364ca3b5e1991
grep -q "$sha" scripts/yt-dlp-licence.txt
version=$(sed -n 's/^Version: *\([0-9.]*\),.*/\1/p' scripts/yt-dlp-licence.txt)
mkdir -p tools
# The app takes the only one it has.
rm -f tools/yt-dlp-*.zip
zip="tools/yt-dlp-$version.zip"
curl -fsSL --retry 3 -o "$zip" "https://github.com/yt-dlp/yt-dlp/releases/download/$version/yt-dlp_macos.zip"
echo "$sha  $zip" | shasum -a 256 -c -
