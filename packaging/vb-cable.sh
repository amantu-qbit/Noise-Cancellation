#!/usr/bin/env bash
# Get VB-CABLE by VB-Audio, which serves as a microphone on Windows, for the
# installer.
#
#     packaging/vb-cable.sh FOLDER
#
# It is not ours and not under our licence. VB-Audio allows to pass the package
# on with an app, unchanged, as long as people can see whose it is and that it
# is donationware: https://vb-audio.com/Services/licensing.htm. The app says so
# where it offers to install it.
set -euo pipefail
folder=$1
url=https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip
sum=bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90

package=$(mktemp)
trap 'rm -f "$package"' EXIT
curl -sSfL --retry 5 --retry-all-errors -o "$package" "$url"
if ! echo "$sum *$package" | sha256sum --check --status; then
    echo "$url is not the package that it was." >&2
    exit 1
fi
rm -rf "$folder"
mkdir -p "$folder"
if command -v unzip >/dev/null; then
    unzip -q "$package" -d "$folder"
else
    # The tar of Windows can do it; that of Git Bash cannot.
    "$(cygpath -u "$SYSTEMROOT")/System32/tar.exe" -xf "$(cygpath -w "$package")" -C "$(cygpath -w "$folder")"
fi
[ -f "$folder/VBCABLE_Setup_x64.exe" ]
