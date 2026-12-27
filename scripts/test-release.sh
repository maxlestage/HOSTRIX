#!/usr/bin/env bash
# Tests tools/release_notes.ry and scripts/publish-release.sh against a
# simulated GitHub (a fake gh keeping its releases in a folder):
#
# - the notes of a version are its section of CHANGELOG.md, and a version
#   without notes is refused before anything is published;
# - a new version is published once, on the commit given, with its notes and
#   its files, the signature with them when there is one; published again, nothing changes; a file missing from a
#   published release is added;
# - a version that lacks a condition (its signature, a key the servers are given,
#   a good night, a task of ROADMAP.md) is refused, and told what is missing;
# - files that do not match (VERSION, SHA256SUMS, the VERSION in the archive)
#   are refused, and so is a tag that exists without a release.
#
# Needs rythme (scripts/install-rythme.sh), tar and sha256sum: it packs its own small archive.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "FAILED: $*" >&2; exit 1; }

# The notes.
rythme tools/release_notes.ry > "$work/notes"
grep -q . "$work/notes" || fail "no notes for the version of Cargo.toml"
! grep -q '^## ' "$work/notes" || fail "the notes run into another version"
cat > "$work/CHANGELOG.md" <<'EOF'
# Release notes

## 2.0.0 — 2027-01-02

- Two.

## 1.0.0 — 2027-01-01

- One.
- Still one.

## 0.9.0 — 2026-12-31

EOF
[ "$(rythme tools/release_notes.ry 1.0.0 "$work/CHANGELOG.md")" = "$(printf -- '- One.\n- Still one.')" ] ||
  fail "the notes of 1.0.0"
[ "$(rythme tools/release_notes.ry 2.0.0 "$work/CHANGELOG.md")" = "- Two." ] || fail "the notes of 2.0.0"
! rythme tools/release_notes.ry 0.9.0 "$work/CHANGELOG.md" 2>/dev/null || fail "empty notes accepted"
! rythme tools/release_notes.ry 1.0 "$work/CHANGELOG.md" 2>/dev/null || fail "a prefix of a version accepted"

# A simulated GitHub.
mkdir -p "$work/bin" "$work/github/releases" "$work/github/tags"
cat > "$work/bin/gh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
echo "gh $*" >> "$GITHUB_STATE/calls"
case "$1 $2" in
  "api repos/"*)
    path=${2#repos/*/*/}
    case "$path" in
      releases/tags/*)
        dir="$GITHUB_STATE/releases/${path#releases/tags/}"
        [ -d "$dir" ] || { echo '{"message":"Not Found"}'; exit 1; }
        ls "$dir/files" ;;
      releases/latest) cat "$GITHUB_STATE/latest" 2>/dev/null || exit 1 ;;
      actions/workflows/nightly.yml/runs*) cat "$GITHUB_STATE/nightly" ;;
      git/ref/tags/*) [ -e "$GITHUB_STATE/tags/${path#git/ref/tags/}" ] || exit 1 ;;
      *) exit 2 ;;
    esac ;;
  "release create")
    tag=$3; shift 3
    dir="$GITHUB_STATE/releases/$tag"
    mkdir -p "$dir/files"
    while [ $# -gt 0 ]; do
      case "$1" in
        --repo) shift ;;
        --target) echo "$2" > "$dir/target"; shift ;;
        --title) echo "$2" > "$dir/title"; shift ;;
        --notes-file) cp "$2" "$dir/notes"; shift ;;
        *) cp "$1" "$dir/files/" ;;
      esac
      shift
    done
    touch "$GITHUB_STATE/tags/$tag" ;;
  "release upload")
    tag=$3; shift 3
    [ "$1" = --repo ] && shift 2
    for file in "$@"; do cp "$file" "$GITHUB_STATE/releases/$tag/files/"; done ;;
  *) exit 2 ;;
esac
EOF
chmod +x "$work/bin/gh"
export PATH="$work/bin:$PATH" GITHUB_STATE="$work/github" GITHUB_REPOSITORY=owner/hostrix
export GITHUB_SHA=0123456789abcdef0123456789abcdef01234567 CHANGELOG="$work/CHANGELOG.md"
export ROADMAP="$work/ROADMAP.md" CONFIGURATION="$work/hostrix.toml"
echo 'public_keys = ["abc123"]' > "$CONFIGURATION"
printf '## Version 1.0 — One\n\n### Phase 1 · A\n- [x] 1.1 Done\n' > "$ROADMAP"
echo success > "$work/github/nightly"
publish() { DIST="$work/dist" RELEASE_VERSION=1.0.0 ./scripts/publish-release.sh; }
calls() { if [ -f "$work/github/calls" ]; then grep -c "$1" "$work/github/calls" || true; else echo 0; fi; }

# Small files of a release, packed as scripts/package.sh packs them.
pack() { # pack VERSION-OUTSIDE VERSION-INSIDE
  rm -rf "$work/dist" "$work/pack"
  mkdir -p "$work/dist" "$work/pack"
  echo "$1" > "$work/dist/VERSION"
  for name in hostrix-linux-x86_64 hostrix-linux-aarch64; do
    mkdir "$work/pack/$name"
    echo "$2" > "$work/pack/$name/VERSION"
    echo "binary of $name" > "$work/pack/$name/hostrixd"
    tar -C "$work/pack" -czf "$work/dist/$name.tar.gz" "$name"
    (cd "$work/dist" && sha256sum "$name.tar.gz" >> SHA256SUMS)
    sum=$(sha256sum "$work/dist/$name.tar.gz" | cut -d' ' -f1)
    printf '"archive_sha256": "%s"\n' "$sum" >> "$work/dist/RELEASE"
  done
}

# Refused before anything is published.
pack 1.0.1 1.0.1
! publish 2>"$work/err" || fail "a VERSION other than Cargo.toml's accepted"
grep -q "says 1.0.1" "$work/err" || fail "unexplained: $(cat "$work/err")"
pack 1.0.0 1.0.1
! publish 2>"$work/err" || fail "an archive of another version accepted"
pack 1.0.0 1.0.0
echo altered >> "$work/dist/hostrix-linux-aarch64.tar.gz"
! publish 2>"$work/err" || fail "an altered archive accepted"
grep -q "does not match its SHA256SUMS" "$work/err" || fail "unexplained: $(cat "$work/err")"
pack 1.0.0 1.0.0
sed -i 's/"archive_sha256": ".*"/"archive_sha256": "0"/' "$work/dist/RELEASE"
! publish 2>"$work/err" || fail "the RELEASE of another archive accepted"
grep -q "RELEASE is not of this" "$work/err" || fail "unexplained: $(cat "$work/err")"
pack 0.9.0 0.9.0
! DIST="$work/dist" RELEASE_VERSION=0.9.0 ./scripts/publish-release.sh 2>"$work/err" ||
  fail "a version without notes published"
grep -q "no notes for 0.9.0" "$work/err" || fail "unexplained: $(cat "$work/err")"
pack 1.0.0 1.0.0
refused() { # refused WHY: said, and nothing published
  ! publish > "$work/out" 2>&1 || fail "published although: $1"
  grep -qF -- "$1" "$work/out" || fail "not said ($1): $(cat "$work/out")"
}
refused "RELEASE.sig is not there"
echo signature > "$work/dist/RELEASE.sig"
refused "who signed is not known"
echo def456 > "$work/dist/SIGNER"
refused "\`public_keys\` does not hold def456"
echo abc123 > "$work/dist/SIGNER"
echo failure > "$work/github/nightly"
refused "it ended with: failure"
echo success > "$work/github/nightly"
echo "- [ ] 1.2 Not yet" >> "$ROADMAP"
refused "to do: 1.2"
sed -i '$d' "$ROADMAP"
echo v1.0.1 > "$work/github/latest"
refused "v1.0.1 is published already"
echo v0.9.0 > "$work/github/latest"
[ "$(calls 'release create')" = 0 ] || fail "something was published"

# Published once, on the commit given.
pack 1.0.0 1.0.0
echo signature > "$work/dist/RELEASE.sig"
echo abc123 > "$work/dist/SIGNER"
publish > "$work/out"
release="$work/github/releases/v1.0.0"
[ "$(cat "$release/target")" = "$GITHUB_SHA" ] || fail "published on another commit"
[ "$(cat "$release/title")" = "HOSTRIX 1.0.0" ] || fail "title $(cat "$release/title")"
[ "$(cat "$release/notes")" = "$(printf -- '- One.\n- Still one.')" ] || fail "notes $(cat "$release/notes")"
for file in hostrix-linux-x86_64.tar.gz hostrix-linux-aarch64.tar.gz SHA256SUMS VERSION RELEASE RELEASE.sig; do
  [ -f "$release/files/$file" ] || fail "$file not published"
done
cmp -s "$release/files/hostrix-linux-x86_64.tar.gz" "$work/dist/hostrix-linux-x86_64.tar.gz" ||
  fail "another archive published"

# Again: nothing changes.
publish > "$work/out"
grep -q "already published" "$work/out" || fail "published twice: $(cat "$work/out")"
[ "$(calls 'release create')" = 1 ] || fail "created twice"
[ "$(calls 'release upload')" = 0 ] || fail "uploaded again"

# A file lost from the release is added.
rm "$release/files/SHA256SUMS"
publish > "$work/out"
[ -f "$release/files/SHA256SUMS" ] || fail "the missing file was not added"
[ "$(calls 'release create')" = 1 ] || fail "created again to add a file"

# A tag without a release is not taken over.
touch "$work/github/tags/v2.0.0"
pack 2.0.0 2.0.0
! DIST="$work/dist" RELEASE_VERSION=2.0.0 ./scripts/publish-release.sh 2>"$work/err" ||
  fail "a release made on a tag that exists already"
grep -q "tag v2.0.0 exists" "$work/err" || fail "unexplained: $(cat "$work/err")"

echo "release: all checks passed"
