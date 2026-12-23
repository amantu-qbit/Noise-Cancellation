#!/usr/bin/env bash
# Install the app from its disk image, check its signature and its parts,
# start it, and see whether its window comes up.
#
#     packaging/try-macos.sh Quell-macos.dmg
set -euo pipefail

place=$(mktemp -d)
hdiutil attach "$1" -mountpoint "$place" -nobrowse -quiet
trap 'hdiutil detach "$place" -quiet || true' EXIT
cp -R "$place/Quell.app" /Applications/
app=/Applications/Quell.app

codesign --verify --deep --strict --verbose=2 "$app"
codesign --verify --strict --all-architectures "$app/Contents/Resources/Quell Microphone.driver"
lipo "$app/Contents/MacOS/quell-desktop" -verify_arch x86_64 arm64
# Without these two, macOS hands out silence and says nothing.
codesign --display --entitlements - --xml "$app" | grep -q com.apple.security.device.audio-input
plutil -extract NSMicrophoneUsageDescription raw "$app/Contents/Info.plist"

"$app/Contents/MacOS/quell-desktop" --check
rm -rf "$app"
