#!/usr/bin/env sh
# Builds the dashboard of HOSTRIX (Egui, WebAssembly) into dist/dashboard/,
# which hostrixd serves from api.dashboard_dir (/usr/share/hostrix/dashboard
# once installed).
#
# Needs the target wasm32-unknown-unknown (rust-toolchain.toml lists it) and
# wasm-bindgen-cli of the same version as the crate wasm-bindgen of Cargo.lock.
set -eu
cd "$(dirname "$0")/.."
out="${1:-dist/dashboard}"
version=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/version = |"/, ""); print; exit }' Cargo.lock)
if ! wasm-bindgen --version 2>/dev/null | grep -q " $version\$"; then
  echo "wasm-bindgen $version is needed: cargo install wasm-bindgen-cli --version $version --locked" >&2
  exit 1
fi
# wasm-bindgen needs the sections a stripped .wasm loses.
CARGO_PROFILE_RELEASE_STRIP=false cargo build --locked --release -p hostrix-dashboard --target wasm32-unknown-unknown
rm -rf "$out"
mkdir -p "$out"
wasm-bindgen --target web --no-typescript --out-dir "$out" \
  target/wasm32-unknown-unknown/release/hostrix_dashboard.wasm
cp crates/hostrix-dashboard/web/index.html crates/hostrix-dashboard/web/dashboard.css \
  crates/hostrix-dashboard/web/start.js crates/hostrix-dashboard/web/sw.js \
  crates/hostrix-dashboard/web/manifest.webmanifest "$out/"
# The icons of the site: one logo for both.
mkdir -p "$out/icons"
cp site/public/img/icon.svg site/public/img/icon-192.png site/public/img/icon-512.png \
  site/public/img/icon-maskable.png site/public/img/apple-touch-icon.png "$out/icons/"
echo "dashboard built in $out ($(du -sh "$out" | cut -f1))"
