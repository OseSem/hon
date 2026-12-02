#!/bin/sh
# Builds hon-gui and puts it in ~/Applications as hon.app, so Spotlight, Launchpad and the
# Dock start it. Pass another folder to put it there instead: bundle.sh /Applications
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dest=${1:-"$HOME/Applications"}

cargo build --manifest-path "$root/Cargo.toml" -p hon-gui --release
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n 1)

app="$root/target/release/hon.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$root/target/release/hon-gui" "$app/Contents/MacOS/"
cp "$here/hon.icns" "$app/Contents/Resources/"
sed "s/VERSION/$version/" "$here/Info.plist" > "$app/Contents/Info.plist"
codesign --force --sign - "$app"

mkdir -p "$dest"
rm -rf "$dest/hon.app"
cp -R "$app" "$dest/"
echo "installed $dest/hon.app"
