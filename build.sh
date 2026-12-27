#!/bin/zsh
set -euo pipefail
cd "${0:A:h}"
export MACOSX_DEPLOYMENT_TARGET=13.0
cargo build --locked --release
app="dist/Trash Cache.app"
mkdir -p "$app/Contents/MacOS"
plutil -lint resources/Info.plist
install -m 644 resources/Info.plist "$app/Contents/Info.plist"
install -m 755 target/release/trash-cache "$app/Contents/MacOS/trash-cache"
codesign --force --sign - --identifier local.trash-cache "$app"
codesign --verify --strict "$app"
