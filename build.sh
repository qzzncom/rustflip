#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
source ./rust-env.sh
cargo build --locked --release
dest="$PWD/dist/看图.app"
mkdir -p dist
stage=$(mktemp -d "$PWD/dist/.stage.XXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/看图.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp assets/Info.plist "$app/Contents/"
cp -R assets/{zh-Hans.lproj,en.lproj,Kantu.icns,NSH-LICENSE.txt,licenses,ui,welcome.png} "$app/Contents/Resources/"
cp "${CARGO_TARGET_DIR:-target}/release/kantu" "$app/Contents/MacOS/"
# Trim local symbols only in the packaged copy, before code signing.
/usr/bin/strip -x "$app/Contents/MacOS/kantu"
plutil -lint "$app/Contents/Info.plist" assets/Kantu.entitlements
identity="${SIGN_IDENTITY:--}"
codesign --force --sign "$identity" --timestamp=none --entitlements assets/Kantu.entitlements "$app"
codesign --verify --strict --verbose=2 "$app"
if [[ -e "$dest" ]]; then
    [[ "$(plutil -extract CFBundleIdentifier raw "$dest/Contents/Info.plist")" == local.lei.kantu ]]
    mv "$dest" "$stage/previous.app"
fi
mv "$app" "$dest"
echo "$dest"
