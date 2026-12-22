#!/usr/bin/env sh
# Installs Rythme and Facile, in the versions HOSTRIX is written with: the site
# (site/) and the tools (tools/). Built from fixed commits of their
# repositories, because their downloads are still those of Rythme 2.2.
#
#   scripts/install-rythme.sh              # in ~/.local/bin
#   scripts/install-rythme.sh /opt/rythme  # in /opt/rythme/bin
#
# To change version: .rythme-version and the two commits below. Needs cargo.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
to=${1:-$HOME/.local}
rythme=39c1a9b54bdc3d6a862afbaf92268ad179d3bcdf # 4.0.0
facile=5235b065996ede27c4f7b860814d2ac23388d321 # 0.6.0, with Rythme 4.0.0
version=$(cat "$root/.rythme-version")
cd "$root"
cargo install --quiet --locked --root "$to" --git https://github.com/maxlestage/Rythme --rev "$rythme" rythme
cargo install --quiet --locked --root "$to" --git https://github.com/maxlestage/Facile --rev "$facile" facile
[ "$("$to/bin/rythme" --version)" = "rythme $version" ] ||
  { echo "this is $("$to/bin/rythme" --version), .rythme-version says $version" >&2; exit 1; }
case "$("$to/bin/facile" --version)" in
  *"(Rythme $version)") ;;
  *) echo "Facile is not built with Rythme $version: $("$to/bin/facile" --version)" >&2; exit 1 ;;
esac
echo "Rythme $version and Facile are in $to/bin"
