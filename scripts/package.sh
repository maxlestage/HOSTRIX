#!/usr/bin/env sh
# Packs HOSTRIX for scripts/install.sh: dist/hostrix-linux-x86_64.tar.gz
# (hostrixd, hostrix-agent, hostrix-node for the machines of a cluster, hostrix
# the command line, the
# dashboard, the example configuration, the systemd units), dist/SHA256SUMS,
# dist/VERSION and dist/RELEASE (what the release is, read by the updates), signed
# in dist/RELEASE.sig when RELEASE_KEY holds the key of the releases
# (hostrix-agent --new-release-key): the files of a release.
#
# Needs the release binaries (cargo build --release -p hostrixd -p
# hostrix-agent -p hostrix-node -p hostrix-cli) and the dashboard (scripts/build-dashboard.sh).
set -eu
cd "$(dirname "$0")/.."
name=hostrix-linux-x86_64
for file in target/release/hostrixd target/release/hostrix-agent target/release/hostrix-node \
  target/release/hostrix dist/dashboard/index.html; do
  [ -f "$file" ] || { echo "$file is missing: build it first" >&2; exit 1; }
done
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/$name"
cp target/release/hostrixd target/release/hostrix-agent target/release/hostrix-node \
  target/release/hostrix "$work/$name/"
cp -R dist/dashboard "$work/$name/dashboard"
cp config/hostrix.example.toml packaging/hostrixd.service packaging/hostrixd.socket \
  packaging/hostrix-agent.service packaging/hostrix-node.service "$work/$name/"
version=$(awk -F'"' '/^version = /{ print $2; exit }' Cargo.toml)
echo "$version" > "$work/$name/VERSION"
tar -C "$work" -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" > SHA256SUMS)
# What hostrix-agent --update reads first.
echo "$version" > dist/VERSION
target/release/hostrix-agent --describe-release dist
echo "packed dist/$name.tar.gz ($version, $(du -h "dist/$name.tar.gz" | cut -f1))"
