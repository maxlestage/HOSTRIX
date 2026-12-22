#!/usr/bin/env sh
# Exports the presentation site as static files for GitHub Pages, from a server
# started by `facile serve`: the pages and the other texts by
# tools/export_site.ry, then the files that are not texts, and the page of an
# unknown address as 404.html.
#
#   scripts/export-site.sh http://localhost:3000 _site /HOSTRIX
set -eu
server=${1:?the address of the site} out=${2:?the folder to write} base=${3:-}
server=${server%/} base=${base%/}
mkdir -p "$out"
out=$(cd "$out" && pwd)
root=$(cd "$(dirname "$0")/.." && pwd)
others=$(mktemp)
trap 'rm -f "$others"' EXIT

# The files of public/, all of them (og.png is only named by full addresses).
mkdir -p "$out/static"
cp -R "$root/site/public/." "$out/static/"

rythme "$root/tools/export_site.ry" "$server" "$out" "$base" > "$others"
while read -r path; do
  curl -fsS --create-dirs -o "$out$path" "$server$path"
done < "$others"

# In French, the language at the root.
status=$(curl -sS -o "$out/404.html" -w '%{http_code}' "$server/__page-introuvable__")
[ "$status" = 404 ] || { echo "an unknown address answers $status, not 404" >&2; exit 1; }
rythme "$root/tools/export_page.ry" "$out/404.html" "$base"
echo "$(find "$out" -type f | wc -l) files in $out"
