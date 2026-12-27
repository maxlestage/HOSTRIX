#!/usr/bin/env sh
# Packs HOSTRIX for scripts/install.sh: dist/hostrix-linux-ARCH.tar.gz
# for the architecture of this machine, x86_64 or aarch64 (hostrixd, hostrix-agent, hostrix-node for the machines of a cluster, hostrix
# the command line, the
# dashboard, the example configuration, the systemd units), dist/SHA256SUMS,
# dist/VERSION and dist/RELEASE (what the release is, read by the updates), signed
# in dist/RELEASE.sig when RELEASE_KEY holds the key of the releases
# (hostrix-agent --new-release-key): the files of a release. dist/SIGNER, the
# public key of who signed, is for scripts/publish-release.sh.
#
# Needs the release binaries, in the folder HOSTRIX_BINARIES or in
# target/release (those published are made by scripts/build-portable.py, to
# start on older systems too) and the dashboard (scripts/build-dashboard.sh).
set -eu
cd "$(dirname "$0")/.."
arch=$(uname -m)
case "$arch" in x86_64 | aarch64) ;; *) echo "HOSTRIX is not built for $arch" >&2; exit 1 ;; esac
name=hostrix-linux-$arch
from=${HOSTRIX_BINARIES:-target/release}
for file in "$from/hostrixd" "$from/hostrix-agent" "$from/hostrix-node" "$from/hostrix" \
  dist/dashboard/index.html; do
  [ -f "$file" ] || { echo "$file is missing: build it first" >&2; exit 1; }
done
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/$name"
# Those of another version, or of another machine, are not of this one.
rm -f dist/hostrix-linux-*.tar.gz
cp "$from/hostrixd" "$from/hostrix-agent" "$from/hostrix-node" "$from/hostrix" \
  "$work/$name/"
cp -R dist/dashboard "$work/$name/dashboard"
cp config/hostrix.example.toml packaging/hostrixd.service packaging/hostrixd.socket \
  packaging/hostrix-agent.service packaging/hostrix-node.service packaging/hostrix-edge.socket \
  packaging/hostrix-machines.service \
  packaging/hostrixd.apparmor "$work/$name/"
version=$(awk -F'"' '/^version = /{ print $2; exit }' Cargo.toml)
echo "$version" > "$work/$name/VERSION"
tar -C "$work" -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" > SHA256SUMS)
# What hostrix-agent --update reads first.
echo "$version" > dist/VERSION
said=$("$from/hostrix-agent" --describe-release dist)
echo "$said"
# The public key of who signed it; empty when nobody did.
echo "$said" | sed -n 's/^RELEASE: .*, signed by \([0-9a-f]*\)$/\1/p' > dist/SIGNER
echo "packed dist/$name.tar.gz ($version, $(du -h "dist/$name.tar.gz" | cut -f1))"
