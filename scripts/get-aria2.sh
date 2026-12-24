#!/usr/bin/env bash
# Puts the aria2c.exe named in scripts/aria2-licence.txt into tools/. Run in Git Bash; needs 7z.
set -euo pipefail
cd "$(dirname "$0")/.."
version=1.37.0
zip="aria2-$version-win-64bit-build1.zip"
mkdir -p tools
curl -fsSL --retry 3 -o "tools/$zip" "https://github.com/aria2/aria2/releases/download/release-$version/$zip"
sha256sum --check <<<"67d015301eef0b612191212d564c5bb0a14b5b9c4796b76454276a4d28d9b288 *tools/$zip"
7z e "tools/$zip" -otools aria2c.exe -r -y >/dev/null
rm "tools/$zip"
