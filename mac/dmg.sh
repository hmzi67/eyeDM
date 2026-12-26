#!/bin/bash
# Packs dist/EyeDM.app (mac/build.sh) into the disk image that people download: open it and drag
# EyeDM to Applications. Usage: mac/dmg.sh name.dmg. Override, for trying it out: DIST.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
ditto "${DIST:-$root/dist}/EyeDM.app" "$work/EyeDM.app"
ln -s /Applications "$work/Applications"
hdiutil create -quiet -ov -volname EyeDM -srcfolder "$work" -format UDZO "$1"
