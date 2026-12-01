#!/bin/bash
set -euo pipefail
project="$(cd "$(dirname "$0")/.." && pwd)"
dest="${1:-$project/dist}"
mkdir -p "$dest"
dest="$(cd "$dest" && pwd)"
stage="$(mktemp -d "$dest/.vorela-dmg.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
"$project/scripts/build-macos.sh" "$stage/image"
app="$stage/image/Vorela.app"
version="$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")"
binary="$app/Contents/MacOS/vorela"
arch="$(lipo -archs "$binary")"
[[ "$("$binary" --version)" == "Vorela $version" ]]
ln -s /Applications "$stage/image/Applications"
name="Vorela-$version-macOS-$arch.dmg"
hdiutil create -fs HFS+ -format UDZO -volname "Vorela $version" -srcfolder "$stage/image" "$stage/$name"
hdiutil verify "$stage/$name"
mv -f "$stage/$name" "$dest/$name"
echo "$dest/$name"
