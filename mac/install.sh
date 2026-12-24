#!/bin/bash
# Installs dist/EyeDM.app (mac/build.sh) for this user, and tells Chrome, Edge, Brave and
# Chromium about it. Needs no administrator rights. Run it again after installing another browser.
#   mac/install.sh              install or update
#   mac/install.sh --uninstall  remove the app; your downloads and the list stay
set -euo pipefail
app="$HOME/Applications/EyeDM.app"
# What it was called before. Its folder below, and its number for macOS, still are.
old="$HOME/Applications/Tidepull.app"
support="$HOME/Library/Application Support"
addon="$support/Tidepull/extension"
host=com.tidepull.host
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
    forget() { rm -f "$1"; }
    each_browser forget
    rm -rf "$app" "$old" "$addon"
    echo "Removed. Also remove the add-on in your browser."
    echo "The list and unfinished downloads are still in $support/Tidepull"
    exit 0
fi

new="${DIST:-$(cd "$(dirname "$0")/.." && pwd)/dist}/EyeDM.app"
[ -d "$new" ] || { echo "$new is missing: run mac/build.sh first" >&2; exit 1; }

mkdir -p "$HOME/Applications" "$support/Tidepull"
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
  "path": "$app/Contents/MacOS/tidepull-host",
  "type": "stdio",
  "allowed_origins": ["chrome-extension://$id/"]
}
J
    plutil -convert json -o /dev/null "$1"
    echo "Registered: $2"
}
each_browser register
# Only now: until here the browsers pointed to it.
rm -rf "$old"
echo "Installed: $app"
echo "The add-on: in the browser's extensions page, turn on Developer mode, choose Load unpacked, and pick"
echo "  $addon"
