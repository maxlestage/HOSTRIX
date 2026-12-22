#!/usr/bin/env sh
# The software bill of materials of what HOSTRIX delivers: one CycloneDX 1.6
# file (JSON) per program, every crate it is built from with its version, its
# license and its checksum, for the Linux of this machine. Written to
# dist/hostrixd.cdx.json, dist/hostrix-agent.cdx.json,
# dist/hostrix-node.cdx.json and dist/hostrix-cli.cdx.json (the command line).
#
# Needs cargo-cyclonedx (cargo install --locked cargo-cyclonedx).
set -eu
cd "$(dirname "$0")/.."
command -v cargo-cyclonedx >/dev/null 2>&1 ||
  { echo "cargo-cyclonedx is missing: cargo install --locked cargo-cyclonedx" >&2; exit 1; }
# It writes a file beside every Cargo.toml of the workspace: the four programs
# are kept, the rest goes.
cargo cyclonedx --format json --spec-version 1.6 --target "$(uname -m)-unknown-linux-gnu" \
  --no-build-deps -qq
mkdir -p dist
for app in hostrixd hostrix-agent hostrix-node hostrix-cli; do
  mv "apps/$app/$app.cdx.json" "dist/$app.cdx.json"
done
find crates apps -maxdepth 2 -name '*.cdx.json' -delete
for app in hostrixd hostrix-agent hostrix-node hostrix-cli; do
  count=$(grep -c '"bom-ref"' "dist/$app.cdx.json" || true)
  [ "$count" -gt 10 ] || { echo "dist/$app.cdx.json lists almost nothing" >&2; exit 1; }
  echo "dist/$app.cdx.json: $count entries"
done
