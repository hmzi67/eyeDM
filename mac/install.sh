#!/bin/bash
# Installs the EyeDM.app beside it, or dist/EyeDM.app (mac/build.sh), for this user, and tells Chrome, Edge, Brave and
# Chromium about it. Needs no administrator rights. Run it again after installing another browser.
#   mac/install.sh              install or update
#   mac/install.sh --uninstall  remove the app; your downloads and the list stay
set -euo pipefail
app="$HOME/Applications/EyeDM.app"
# What it was called before.
old="$HOME/Applications/Tidepull.app"
oldhost=com.tidepull.host
support="$HOME/Library/Application Support"
data="$support/EyeDM"
addon="$data/extension"
host=com.eyedm.host
id=clpjlmjhljigfionkipgjlipjngpiggg

if pgrep -qf "^$app/Contents/MacOS/EyeDM|^$old/Contents/MacOS/Tidepull"; then
    echo "Quit EyeDM first." >&2
    exit 1
fi

each_browser() {
    local b
    for b in "Google/Chrome" "Microsoft Edge" "BraveSoftware/Brave-Browser" "Chromium"; do
        # A folder for a browser that is not there would only be litter.
        if [ -d "$support/$b" ]; then "$1" "$support/$b/NativeMessagingHosts/$host.json" "$b"; fi
    done
}

if [ "${1:-}" = --uninstall ]; then
    forget() { rm -f "$1" "$(dirname "$1")/$oldhost.json"; }
    each_browser forget
    rm -rf "$app" "$old" "$addon" "$support/Tidepull/extension"
    echo "Removed. Also remove the add-on in your browser."
    echo "The list and unfinished downloads are still in $data"
    exit 0
fi

here=$(cd "$(dirname "$0")" && pwd)
# In a download they lie side by side.
if [ -d "$here/EyeDM.app" ]; then DIST=$here; fi
new="${DIST:-$here/../dist}/EyeDM.app"
[ -d "$new" ] || { echo "$new is missing: run mac/build.sh first" >&2; exit 1; }

mkdir -p "$HOME/Applications"
# Before anything makes the new folder: the list, unfinished downloads and tools are in it.
if [ -d "$support/Tidepull" ] && [ ! -e "$data" ]; then
    mv "$support/Tidepull" "$data"
    moved=1
fi
mkdir -p "$data"
rm -rf "$app.new"
cp -R "$new" "$app.new"
rm -rf "$app"
mv "$app.new" "$app"
# Browsers load it from a folder, and cannot look into an app.
rm -rf "$addon"
cp -R "$app/Contents/Resources/extension" "$addon"

register() {
    mkdir -p "$(dirname "$1")"
    cat >"$1" <<J
{
  "name": "$host",
  "description": "Hands downloads to EyeDM",
  "path": "$app/Contents/MacOS/eyedm-host",
  "type": "stdio",
  "allowed_origins": ["chrome-extension://$id/"]
}
J
    plutil -convert json -o /dev/null "$1"
    rm -f "$(dirname "$1")/$oldhost.json"
    echo "Registered: $2"
}
each_browser register
# Only now: until here the browsers pointed to it.
rm -rf "$old"
echo "Installed: $app"
echo "The add-on: in the browser's extensions page, turn on Developer mode, choose Load unpacked, and pick"
echo "  $addon"
if [ -n "${moved:-}" ]; then
    echo "The app was called Tidepull before: remove the add-on you have and load it again from there."
fi
