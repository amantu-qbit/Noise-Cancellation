#!/usr/bin/env bash
# Print what the change log says about a version, followed by which file is
# for whom.
#
#     packaging/notes.sh v0.2.0
set -euo pipefail
cd "$(dirname "$0")/.."
version=${1#v}

awk -v heading="## $version " '
    index($0, heading) == 1 { found = 1; next }
    /^## / { found = 0 }
    found { print }
' CHANGELOG.md

cat <<TABLE

## Downloads

| System | File |
|---|---|
| Windows 10 and 11 | \`Quell-windows-x64-setup.exe\`, for ARM computers \`Quell-windows-arm64-setup.exe\` |
| macOS 14.2 or newer | \`Quell-macos.dmg\`, for Apple silicon and Intel |
| Ubuntu 22.04, Debian 12 or newer | \`Quell-linux-x86_64.deb\` |
| Fedora and relatives | \`Quell-linux-x86_64.rpm\` |
| Any other Linux | \`Quell-linux-x86_64.AppImage\` |
| Command line, server, C library | \`quell-linux-…\`, \`quell-macos\`, \`quell-windows-…\` |
| Server as a container | \`docker run -p 8080:8080 ghcr.io/amantu-qbit/quelld:$version\` |

The Linux files exist for \`aarch64\` as well. \`SHA256SUMS.txt\` holds the checksums, and
\`gh attestation verify FILE --repo amantu-qbit/Noise-Cancellation\` proves that a file was built by
this repository's workflow.
TABLE
