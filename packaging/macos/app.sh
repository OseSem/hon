#!/bin/sh
# Wraps a hon-gui binary in hon.app, ad-hoc signed: app.sh <hon-gui binary> <folder>.
# bundle.sh uses it for a local install, and the release for its macOS download.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
bin=$1
out=$2

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n 1)
app="$out/hon.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/hon-gui"
cp "$here/hon.icns" "$app/Contents/Resources/"
sed "s/VERSION/$version/" "$here/Info.plist" > "$app/Contents/Info.plist"
codesign --force --sign - "$app"
