#!/usr/bin/env bash
# Deploys the presentation site (site/) to Heroku with the RYFORGE buildpack,
# through the Heroku Platform API only: no Heroku CLI, no git push, so it runs
# from GitHub Actions (and from a phone, with "Run workflow").
#
#   HEROKU_API_KEY=... scripts/deploy-site-heroku.sh [RYFORGE_DIR]
#
# RYFORGE_DIR, a checkout of the RYFORGE buildpack, is sent to Heroku as an
# archive with the build: Heroku cannot read a private GitHub repository. Without
# it, Heroku downloads the buildpack from https://github.com/maxlestage/RYFORGE.
#
# Settings (environment): HEROKU_APP_NAME (default hostrix), HEROKU_REGION (us or
# eu, default eu), SITE_DIR (default site), SOURCE_VERSION (default: git HEAD).
set -euo pipefail

APP=${HEROKU_APP_NAME:-hostrix}
REGION=${HEROKU_REGION:-eu}
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
SITE=${SITE_DIR:-$ROOT/site}
RYFORGE_DIR=${1:-}
VERSION=${SOURCE_VERSION:-$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo local)}
API=https://api.heroku.com
: "${HEROKU_API_KEY:?HEROKU_API_KEY is missing (Settings, Secrets and variables, Actions)}"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

heroku() {
  local method=$1 path=$2
  shift 2
  curl -fsS --retry 3 --retry-delay 2 -X "$method" "$API$path" \
    -H "Accept: application/vnd.heroku+json; version=3" \
    -H "Authorization: Bearer $HEROKU_API_KEY" \
    -H "Content-Type: application/json" "$@"
}

# Uploads an archive to Heroku's storage and prints the address Heroku reads it from.
upload() {
  local source
  source=$(heroku POST /sources)
  curl -fsS --retry 3 -X PUT -H "Content-Type:" --data-binary "@$1" "$(jq -r .source_blob.put_url <<<"$source")" >/dev/null
  jq -r .source_blob.get_url <<<"$source"
}

echo "→ App $APP"
if ! heroku GET "/apps/$APP" >"$work/app.json" 2>/dev/null; then
  echo "  created on heroku-26 ($REGION)"
  heroku POST /apps -d "$(jq -n --arg n "$APP" --arg r "$REGION" '{name: $n, region: $r, stack: "heroku-26"}')" >"$work/app.json"
fi
web_url=$(jq -r .web_url "$work/app.json")
site_url=${web_url%/}

# The address of the site, for canonical URLs, hreflang, the sitemap and social cards.
heroku PATCH "/apps/$APP/config-vars" -d "$(jq -n --arg u "$site_url" '{SITE_URL: $u}')" >/dev/null

echo "→ Site archive ($SITE)"
tar -czf "$work/site.tgz" -C "$SITE" --exclude='./tests/browser' --exclude='.env' .
site_blob=$(upload "$work/site.tgz")

if [ -n "$RYFORGE_DIR" ]; then
  echo "→ RYFORGE buildpack archive ($RYFORGE_DIR)"
  tar -czf "$work/ryforge.tgz" -C "$RYFORGE_DIR" bin lib buildpack.toml
  buildpack=$(upload "$work/ryforge.tgz")
else
  buildpack=https://github.com/maxlestage/RYFORGE
fi

echo "→ Build $VERSION"
build=$(heroku POST "/apps/$APP/builds" -d "$(jq -n --arg s "$site_blob" --arg v "$VERSION" --arg b "$buildpack" \
  '{source_blob: {url: $s, version: $v}, buildpacks: [{url: $b}]}')")
id=$(jq -r .id <<<"$build")
# The log of the build, as Heroku writes it.
curl -fsSN "$(jq -r .output_stream_url <<<"$build")" || true

status=pending
for _ in $(seq 1 120); do
  status=$(heroku GET "/apps/$APP/builds/$id" | jq -r .status)
  [ "$status" != pending ] && break
  sleep 5
done
if [ "$status" != succeeded ]; then
  echo "✗ The build ended with: $status" >&2
  exit 1
fi

echo "→ Health check $site_url/health"
for _ in $(seq 1 30); do
  if curl -fsS "$site_url/health" >/dev/null 2>&1; then
    echo "✓ Live: $site_url"
    exit 0
  fi
  sleep 5
done
echo "✗ $site_url/health did not answer" >&2
exit 1
