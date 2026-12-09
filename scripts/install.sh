#!/bin/sh
# Installs, or reinstalls, the newest build of this fork in /Applications and opens it:
#
#   curl -fsSL https://raw.githubusercontent.com/sanchitcop19/macos-parametric-eq/main/scripts/install.sh | sh
#
# Downloaded this way the app carries no quarantine flag, so it opens without the
# Gatekeeper prompt. From then on it updates itself from the fork's releases.
set -eu
repo=${EQ_REPO:-sanchitcop19/macos-parametric-eq}
base="https://github.com/$repo/releases/latest/download"

dest=/Applications
[ -w "$dest" ] || dest="$HOME/Applications"
mkdir -p "$dest"
app="$dest/EQ.app"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
echo "Downloading EQ from $repo..."
curl -fsSL -o "$work/EQ.zip" "$base/EQ.zip"
curl -fsSL -o "$work/EQ.zip.sha256" "$base/EQ.zip.sha256"
(cd "$work" && shasum -a 256 -c EQ.zip.sha256 >/dev/null) ||
    { echo "error: EQ.zip does not match its checksum" >&2; exit 1; }
ditto -x -k "$work/EQ.zip" "$work/unpacked"
codesign --verify --strict "$work/unpacked/EQ.app"
# Signed with this Mac's own certificate, the app keeps its audio permission across updates.
/bin/sh "$work/unpacked/EQ.app/Contents/Resources/local-sign.sh" "$work/unpacked/EQ.app"

if pgrep -x eq >/dev/null; then
    echo "Quitting the running EQ..."
    pkill -x eq || true
    i=0
    while pgrep -x eq >/dev/null && [ "$i" -lt 50 ]; do sleep 0.2; i=$((i + 1)); done
fi
rm -rf "$app"
ditto "$work/unpacked/EQ.app" "$app"
xattr -dr com.apple.quarantine "$app" 2>/dev/null || true
open "$app"
echo "Installed $("$app/Contents/MacOS/eq" --version) in $dest. It updates itself from now on."
