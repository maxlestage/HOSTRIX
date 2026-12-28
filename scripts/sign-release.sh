#!/usr/bin/env bash
# Signs dist/RELEASE, that `hostrix-agent --describe-release dist` wrote, with
# the key in RELEASE_KEY (hostrix-agent --new-release-key): dist/RELEASE.sig, and
# dist/SIGNER, the public key of who signed. The same signature as
# `RELEASE_KEY=… hostrix-agent --describe-release dist`, made by openssl: in the
# CI, no program built from the dependencies is ever near the key.
#
#   RELEASE_KEY=… scripts/sign-release.sh [FOLDER]
#
# Without a key, nothing is signed. An archive that RELEASE does not describe is
# refused.
set -euo pipefail
dist=${1:-"$(cd "$(dirname "$0")/.." && pwd)/dist"}
key=$(tr -d '[:space:]' <<< "${RELEASE_KEY:-}")
unset RELEASE_KEY
rm -f "$dist/RELEASE.sig" "$dist/SIGNER"
if [ -z "$key" ]; then echo "not signed: RELEASE_KEY is not set"; exit 0; fi
# Never what was given: it may be the key, badly copied.
[[ $key =~ ^[0-9a-fA-F]{64}$ ]] || { echo "the key of the releases is not 64 hexadecimal digits" >&2; exit 1; }
for archive in "$dist"/hostrix-linux-*.tar.gz; do
  sum=$(sha256sum "$archive" | cut -d' ' -f1)
  grep -q "\"archive_sha256\": *\"$sum\"" "$dist/RELEASE" ||
    { echo "RELEASE does not describe ${archive##*/}" >&2; exit 1; }
done
# shellcheck disable=SC2001 # not the same in every bash
bytes() { printf '%b' "$(sed 's/../\\x&/g' <<< "$1")"; }
hex() { od -An -v -tx1 | tr -d ' \n'; }
# An Ed25519 private key, as PKCS #8.
private() { bytes "302e020100300506032b657004220420$key"; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# What is signed says what it is (crates/hostrix-update).
{ printf 'hostrix release\n'; cat "$dist/RELEASE"; } > "$work/message"
signature=$(openssl pkeyutl -sign -rawin -keyform DER -inkey <(private) -in "$work/message" | hex)
[ ${#signature} -eq 128 ] || { echo "openssl did not sign" >&2; exit 1; }
echo "$signature" > "$dist/RELEASE.sig"
openssl pkey -inform DER -in <(private) -pubout -outform DER | tail -c 32 | hex > "$dist/SIGNER"
echo >> "$dist/SIGNER"
echo "signed by $(cat "$dist/SIGNER")"
