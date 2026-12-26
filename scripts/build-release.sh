#!/usr/bin/env bash
# Builds dist/EyeDM-Setup.exe and dist/SHA256SUMS.txt. Run in Git Bash; needs cargo and
# in tools/ yt-dlp.exe (version and checksum: scripts/yt-dlp-licence.txt), aria2c.exe
# (scripts/get-aria2.sh) and ffmpeg.exe (scripts/build-ffmpeg.sh windows). Overrides, for trying
# it out: CARGO_TARGET_DIR, DIST, YTDLP, ARIA2C, FFMPEG.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$(pwd -W 2>/dev/null || pwd)
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
dist="${DIST:-$root/dist}"
# Git Bash would turn options such as /S into paths.
export MSYS2_ARG_CONV_EXCL='*' MSYS_NO_PATHCONV=1

version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' Cargo.toml)
[ -n "$version" ] || { echo "no version in Cargo.toml" >&2; exit 1; }
icon="$root/assets/eyedm.ico"
[ -f "$icon" ] || { echo "$icon is missing" >&2; exit 1; }
[ -f extension/manifest.json ] || { echo "extension/manifest.json is missing" >&2; exit 1; }

# Programs of their own that go along (docs/VIDEO.md, docs/TORRENTS.md); these very files and no others.
ytdlp="${YTDLP:-$root/tools/yt-dlp.exe}"
ytdlp_sha=4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6
[ -f "$ytdlp" ] || { echo "$ytdlp is missing" >&2; exit 1; }
grep -q "$ytdlp_sha" scripts/yt-dlp-licence.txt || { echo "scripts/yt-dlp-licence.txt is about another yt-dlp" >&2; exit 1; }
aria2c="${ARIA2C:-$root/tools/aria2c.exe}"
aria2c_sha=be2099c214f63a3cb4954b09a0becd6e2e34660b886d4c898d260febfe9d70c2
[ -f "$aria2c" ] || { echo "$aria2c is missing: run scripts/get-aria2.sh" >&2; exit 1; }
grep -q "$aria2c_sha" scripts/aria2-licence.txt || { echo "scripts/aria2-licence.txt is about another aria2c" >&2; exit 1; }
# Our own build, so no fixed checksum.
ffmpeg="${FFMPEG:-$root/tools/ffmpeg.exe}"
[ -f "$ffmpeg" ] || { echo "$ffmpeg is missing: see CONTRIBUTING.md" >&2; exit 1; }

echo "== dependencies (CONTRIBUTING.md)"
tree=$(cargo tree --workspace --locked --target x86_64-pc-windows-gnu -e normal,build,dev --prefix none)
if grep -E '^(windows-link|getrandom|cc|ring|aws-lc-sys|openssl-sys) ' <<<"$tree"; then
    echo "these need tools this project does without" >&2
    exit 1
fi

echo "== build $version"
cargo build --release --locked -p dm-app -p dm-host -p dm-setup
out="$CARGO_TARGET_DIR/release"
tools="$out/setup-tools.exe"

work="$CARGO_TARGET_DIR/setup-stage"
rm -rf "$work"
mkdir -p "$work/files" "$dist"
cp "$out/eyedm.exe" "$work/files/EyeDM.exe"
cp "$out/eyedm-host.exe" "$work/files/eyedm-host.exe"
cp "$out/eyedm-setup.exe" "$work/files/Uninstall.exe"
cp "$out/eyedm-setup.exe" "$work/stub.exe"
cp -r extension "$work/files/extension"
# Everything as it is, except the notes for developers.
rm -f "$work/files/extension/README.md"
if find "$work/files/extension" -name '.*' -o -name node_modules -o -name '*.test.*' | grep .; then
    echo "these do not belong in the add-on" >&2
    exit 1
fi

cp LICENSE "$work/files/LICENSE.txt"
cp THIRD-PARTY-LICENSES.txt "$work/files/"
mkdir "$work/files/tools"
cp "$ytdlp" "$work/files/tools/yt-dlp.exe"
cp scripts/yt-dlp-licence.txt "$work/files/tools/yt-dlp-licence.txt"
# The copy is what gets packed, so the copy is checked.
sha256sum --check --status <<<"$ytdlp_sha *$work/files/tools/yt-dlp.exe" || {
    echo "$ytdlp is not the expected file" >&2
    exit 1
}
cp "$aria2c" "$work/files/tools/aria2c.exe"
cp scripts/aria2-licence.txt "$work/files/tools/aria2-licence.txt"
sha256sum --check --status <<<"$aria2c_sha *$work/files/tools/aria2c.exe" || {
    echo "$aria2c is not the expected file" >&2
    exit 1
}
cp "$ffmpeg" "$work/files/tools/ffmpeg.exe"
cp scripts/ffmpeg-licence.txt "$work/files/tools/ffmpeg-licence.txt"
"$work/files/tools/ffmpeg.exe" -v error -y -f mov -i mac/brand/opening.mov -c copy -f mp4 "$work/film.mp4"
[ -s "$work/film.mp4" ] || { echo "$ffmpeg does not work" >&2; exit 1; }

echo "== icon and version"
"$tools" stamp "$work/files/EyeDM.exe" "$icon" "$version" "EyeDM" EyeDM.exe
"$tools" stamp "$work/files/eyedm-host.exe" "$icon" "$version" "EyeDM browser link" eyedm-host.exe
"$tools" stamp "$work/files/Uninstall.exe" "$icon" "$version" "Uninstall EyeDM" Uninstall.exe
"$tools" stamp "$work/stub.exe" "$icon" "$version" "EyeDM Setup" EyeDM-Setup.exe
"$tools" check "$work/files/EyeDM.exe" "$version"
"$tools" check "$work/files/Uninstall.exe" "$version" imports
# The app still starts and closes, on a desktop nobody sees and with an empty data folder.
"$tools" try "$work/files/EyeDM.exe" "$work/data"
code=0
"$work/files/eyedm-host.exe" </dev/null >/dev/null 2>&1 || code=$?
[ "$code" -lt 126 ] || { echo "eyedm-host.exe does not run ($code)" >&2; exit 1; }

echo "== pack"
setup="$work/EyeDM-Setup.exe"
"$tools" pack "$work/stub.exe" "$work/files" "$version" "$setup"
"$tools" check "$setup" "$version" imports

echo "== try it in a scratch folder"
try="$work/try"
mkdir -p "$try"
test_args=(/S /TESTMODE "/TESTREG=Software\\EyeDMTest\\release-$$" "/TESTROOT=$(sed 's|/|\\|g' <<<"$try")")
log="$(sed 's|/|\\|g' <<<"$try")\\log.txt"
"$setup" "${test_args[@]}" "/LOG=$log" || { cat "$try/log.txt" >&2; exit 1; }
for f in $(cd "$work/files" && find . -type f | sed 's| |?|g'); do
    cmp "$work/files/"$f "$try/programs/EyeDM/"$f
done
rm "$try/log.txt"
"$try/programs/EyeDM/Uninstall.exe" "${test_args[@]}" "/LOG=$log"
for _ in $(seq 120); do
    grep -q '^exit code' "$try/log.txt" 2>/dev/null && break
    sleep 0.5
done
grep -q '^exit code 0' "$try/log.txt" || { cat "$try/log.txt" >&2; exit 1; }
[ ! -e "$try/programs/EyeDM" ] || { echo "uninstalling left files" >&2; exit 1; }
reg.exe delete "HKCU\\Software\\EyeDMTest\\release-$$" /f >/dev/null 2>&1 || true
[ -n "$(reg.exe query "HKCU\\Software\\EyeDMTest" 2>/dev/null)" ] || reg.exe delete "HKCU\\Software\\EyeDMTest" /f >/dev/null 2>&1 || true

cp "$setup" "$dist/EyeDM-Setup.exe.new"
mv -f "$dist/EyeDM-Setup.exe.new" "$dist/EyeDM-Setup.exe"
"$tools" sums "$dist/SHA256SUMS.txt" "$dist/EyeDM-Setup.exe"
echo "== done"
cat "$dist/SHA256SUMS.txt"
