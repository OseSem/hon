#!/bin/sh
# Builds hon-gui and puts it in ~/Applications as hon.app, so Spotlight, Launchpad and the
# Dock start it. Pass another folder to put it there instead: bundle.sh /Applications
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dest=${1:-"$HOME/Applications"}

cargo build --manifest-path "$root/Cargo.toml" -p hon-gui --release
"$here/app.sh" "$root/target/release/hon-gui" "$root/target/release"

mkdir -p "$dest"
rm -rf "$dest/hon.app"
cp -R "$root/target/release/hon.app" "$dest/"
echo "installed $dest/hon.app"
