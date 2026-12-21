#!/usr/bin/env sh
# Prints the notes of a version: its section of CHANGELOG.md (`## X.Y.Z — date`),
# without the heading. Fails when the version has no section, or an empty one.
#
#   scripts/release-notes.sh            # the version of Cargo.toml
#   scripts/release-notes.sh 0.2.0 [CHANGELOG.md]
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
version=${1:-$(awk -F'"' '/^version = /{ print $2; exit }' "$root/Cargo.toml")}
changelog=${2:-$root/CHANGELOG.md}
[ -f "$changelog" ] || { echo "$changelog is missing" >&2; exit 1; }
notes=$(awk -v version="$version" '
  /^## / {
    if (inside) exit
    split($0, words, " ")
    if (words[2] == version) { inside = 1; next }
  }
  inside { print }
' "$changelog" | sed -e '/./,$!d')
if [ -z "$(printf '%s' "$notes" | tr -d '[:space:]')" ]; then
  echo "$changelog has no notes for $version: add a section \"## $version — date\"" >&2
  exit 1
fi
printf '%s\n' "$notes"
