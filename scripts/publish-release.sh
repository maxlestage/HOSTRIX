#!/usr/bin/env sh
# Publishes the files of scripts/package.sh as the GitHub release vX.Y.Z, with
# the notes of CHANGELOG.md (tools/release_notes.ry): run by the CI once a
# branch is merged into master, on the commit that built them.
#
# A version already published is left as it is (only a file missing from it is
# added): raise the version in Cargo.toml to publish again. The files are
# checked first: their VERSION is the version of Cargo.toml, the archives
# (x86_64 and ARM64) match their SHA256SUMS and hold the same VERSION. A new
# version must also meet the conditions of tools/release_check.ry: newer, its
# notes and its tasks complete, the last nightly run good, its files signed
# with a key the servers are given (config/hostrix.example.toml).
#
#   GITHUB_REPOSITORY=owner/repo GITHUB_SHA=… scripts/publish-release.sh
#
# Settings (environment): DIST (default dist), RELEASE_VERSION (default the
# version of Cargo.toml), CHANGELOG (default CHANGELOG.md). Needs gh, logged in
# with the right to write the repository's contents (GH_TOKEN), and rythme
# (scripts/install-rythme.sh).
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
dist=${DIST:-$root/dist}
version=${RELEASE_VERSION:-$(awk -F'"' '/^version = /{ print $2; exit }' "$root/Cargo.toml")}
changelog=${CHANGELOG:-$root/CHANGELOG.md}
repository=${GITHUB_REPOSITORY:?which repository: GITHUB_REPOSITORY=owner/repo}
target=${GITHUB_SHA:?which commit: GITHUB_SHA}
archives="hostrix-linux-x86_64 hostrix-linux-aarch64"
tag="v$version"
die() { echo "publish-release: $*" >&2; exit 1; }

files="SHA256SUMS VERSION RELEASE"
for name in $archives; do files="$name.tar.gz $files"; done
# Its signature, when it was packed with the key of the releases.
if [ -f "$dist/RELEASE.sig" ]; then files="$files RELEASE.sig"; fi
for file in $files; do
  [ -f "$dist/$file" ] || die "$dist/$file is missing: run scripts/package.sh first"
done
[ "$(cat "$dist/VERSION")" = "$version" ] ||
  die "$dist/VERSION says $(cat "$dist/VERSION"), Cargo.toml $version"
for name in $archives; do
  (cd "$dist" && grep " $name.tar.gz\$" SHA256SUMS | sha256sum -c --status) ||
    die "$name.tar.gz does not match its SHA256SUMS"
  packed=$(tar -xzOf "$dist/$name.tar.gz" "$name/VERSION" 2>/dev/null) ||
    die "$name.tar.gz holds no VERSION"
  [ "$packed" = "$version" ] || die "$name.tar.gz holds version $packed, not $version"
  sum=$(sha256sum "$dist/$name.tar.gz" | cut -d' ' -f1)
  grep -q "\"archive_sha256\": *\"$sum\"" "$dist/RELEASE" ||
    die "RELEASE is not of this $name.tar.gz: run hostrix-agent --describe-release again"
done

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
rythme "$root/tools/release_notes.ry" "$version" "$changelog" > "$work/notes.md"

if assets=$(gh api "repos/$repository/releases/tags/$tag" --jq '.assets[].name' 2>/dev/null); then
  missing=""
  for file in $files; do
    printf '%s\n' "$assets" | grep -qx "$file" || missing="$missing $dist/$file"
  done
  if [ -z "$missing" ]; then
    echo "$tag is already published: nothing to do (raise the version to publish again)"
    exit 0
  fi
  echo "$tag is published without$missing: added"
  # shellcheck disable=SC2086 # one word per file
  gh release upload "$tag" --repo "$repository" $missing
  exit 0
fi
if gh api "repos/$repository/git/ref/tags/$tag" >/dev/null 2>&1; then
  die "the tag $tag exists but no release does: publish it by hand, or raise the version"
fi
if published=$(gh api "repos/$repository/releases/latest" --jq '.tag_name' 2>/dev/null); then :; else published=""; fi
nightly=$(gh api "repos/$repository/actions/workflows/nightly.yml/runs?branch=master&status=completed&per_page=1" \
  --jq '.workflow_runs[0].conclusion // empty') || die "how the last night ended is not known"
signer=""
if [ -f "$dist/RELEASE.sig" ]; then
  signer=$(cat "$dist/SIGNER") || die "who signed is not known: run hostrix-agent --describe-release again"
fi
(cd "$root" && CHANGELOG="$changelog" PUBLISHED="$published" NIGHTLY="$nightly" SIGNER="$signer" \
  rythme tools/release_check.ry "$version") || die "$version is not published: see what is missing above"
set --
for file in $files; do set -- "$@" "$dist/$file"; done
gh release create "$tag" --repo "$repository" --target "$target" \
  --title "HOSTRIX $version" --notes-file "$work/notes.md" \
  "$@"
echo "published $tag ($target): https://github.com/$repository/releases/tag/$tag"
