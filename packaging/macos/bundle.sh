#!/bin/sh
# Builds hon-gui and puts it in ~/Applications as hon.app, so Spotlight, Launchpad and the
# Dock start it. Pass another folder to put it there instead: bundle.sh /Applications
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dest=${1:-"$HOME/Applications"}

# gpui compiles its Metal shaders at build time. Xcode 26 and later ship the compiler as a
# separate download; without it, build with the shaders compiled when hon-gui starts.
if xcrun --sdk macosx metal --version >/dev/null 2>&1; then
    cargo build --manifest-path "$root/Cargo.toml" -p hon-gui --release
else
    echo "bundle.sh: no Metal shader compiler (xcrun metal fails), so hon-gui will compile its" >&2
    echo "  shaders each time it starts. Install it with: xcodebuild -downloadComponent MetalToolchain" >&2
    cargo build --manifest-path "$root/Cargo.toml" -p hon-gui --release --features runtime-shaders
fi
"$here/app.sh" "$root/target/release/hon-gui" "$root/target/release"

mkdir -p "$dest"
rm -rf "$dest/hon.app"
cp -R "$root/target/release/hon.app" "$dest/"
echo "installed $dest/hon.app"
