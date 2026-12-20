#!/usr/bin/env sh
# Packs HOSTRIX for scripts/install.sh: dist/hostrix-linux-x86_64.tar.gz
# (hostrixd, hostrix-agent, the dashboard, the example configuration, the
# systemd services) and dist/SHA256SUMS.
#
# Needs the release binaries (cargo build --release -p hostrixd -p
# hostrix-agent) and the dashboard (scripts/build-dashboard.sh).
set -eu
cd "$(dirname "$0")/.."
name=hostrix-linux-x86_64
for file in target/release/hostrixd target/release/hostrix-agent dist/dashboard/index.html; do
  [ -f "$file" ] || { echo "$file is missing: build it first" >&2; exit 1; }
done
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/$name"
cp target/release/hostrixd target/release/hostrix-agent "$work/$name/"
cp -R dist/dashboard "$work/$name/dashboard"
cp config/hostrix.example.toml packaging/hostrixd.service packaging/hostrix-agent.service "$work/$name/"
version=$(awk -F'"' '/^version = /{ print $2; exit }' Cargo.toml)
echo "$version" > "$work/$name/VERSION"
tar -C "$work" -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" > SHA256SUMS)
echo "packed dist/$name.tar.gz ($version, $(du -h "dist/$name.tar.gz" | cut -f1))"
