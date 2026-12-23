#!/usr/bin/env bash
# All places that name the version have to name the same one, and the change
# log has to say what is new in it.
#
#     packaging/version.sh [v0.2.0]
#
# With a tag, the version has to be that of the tag as well.
set -euo pipefail
cd "$(dirname "$0")/.."

version_in() { sed -n 's/^version = "\(.*\)"$/\1/p' "$1" | head -n 1; }

version=$(version_in Cargo.toml)
failed=0
say() { echo "$1" >&2; failed=1; }

[ -n "$version" ] || say "Cargo.toml names no version."
for file in apps/Cargo.toml; do
    [ "$(version_in "$file")" = "$version" ] ||
        say "$file names version $(version_in "$file"), Cargo.toml $version."
done
grep -q "^## $version " CHANGELOG.md || say "CHANGELOG.md has no heading '## $version (date)'."
if [ -n "${1:-}" ] && [ "$1" != "v$version" ]; then
    say "The tag is $1, but the version is $version."
fi
[ "$failed" = 0 ] && echo "$version"
exit "$failed"
