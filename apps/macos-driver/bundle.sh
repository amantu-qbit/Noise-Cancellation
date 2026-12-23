#!/bin/sh
# Puts "Quell Microphone.driver" together, for both kinds of Macs, and signs it.
#
#   ./bundle.sh [folder [icon.icns]]
#
# It goes into the folder, which is target/bundle if none is given. The icon is what apps may show
# next to the name of the microphone. APPLE_SIGNING_IDENTITY names a "Developer ID Application"
# certificate. Without one, or with "-", the signature is an ad hoc one, which keeps the files from
# being changed but does not say who has made them.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
folder=${1:-$here/target/bundle}
icon=${2:-}
identity=${APPLE_SIGNING_IDENTITY:--}
crate="$here/driver/Cargo.toml"

# The oldest macOS that it is made for. The standard library of Rust runs on older ones.
MACOSX_DEPLOYMENT_TARGET=12.0
export MACOSX_DEPLOYMENT_TARGET

for target in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --release --locked --manifest-path "$crate" --target "$target"
done
built=$(cargo metadata --format-version 1 --no-deps --manifest-path "$crate" |
    sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
version=$(cargo pkgid --manifest-path "$crate")
version=${version##*[#@]}

bundle="$folder/Quell Microphone.driver"
mkdir -p "$bundle/Contents/MacOS"
program="$bundle/Contents/MacOS/QuellMicrophone"
lipo -create -output "$program" \
    "$built/aarch64-apple-darwin/release/libquell_microphone.dylib" \
    "$built/x86_64-apple-darwin/release/libquell_microphone.dylib"
# Otherwise the file tells where it was built.
install_name_tool -id QuellMicrophone "$program"
sed -e "s/VERSION/$version/" -e "s/MINIMUM/$MACOSX_DEPLOYMENT_TARGET/" "$here/driver/Info.plist" \
    > "$bundle/Contents/Info.plist"
plutil -lint "$bundle/Contents/Info.plist"
if [ -n "$icon" ]; then
    mkdir -p "$bundle/Contents/Resources"
    cp "$icon" "$bundle/Contents/Resources/Icon.icns"
fi

if [ "$identity" = "-" ]; then
    codesign --force --sign - "$bundle"
else
    # Apple notarizes only what has a time stamp and the flag of the hardened runtime.
    codesign --force --timestamp --options runtime --sign "$identity" "$bundle"
fi
codesign --verify --strict --all-architectures "$bundle"
codesign --display --verbose=2 "$bundle"
lipo -info "$program"
echo "Quell Microphone $version is in $bundle"
