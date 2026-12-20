#!/usr/bin/env bash
# Tests scripts/install.sh on the real systems it supports, in containers:
# Debian 13 and Ubuntu 26.04 LTS. For each:
#
# - the installer runs from the archive of scripts/package.sh, the owner
#   account made, the service not started (no systemd in a container);
# - hostrixd then runs as the user hostrix: /health, the dashboard and the
#   sign-in of the owner answer;
# - the files have their owners and modes, the service its unit;
# - the installer runs again (an upgrade): the configuration stays;
# - a system it does not support, and an archive altered, are refused.
#
# Needs Docker, and dist/hostrix-linux-x86_64.tar.gz.
set -euo pipefail
cd "$(dirname "$0")/.."
[ -f dist/hostrix-linux-x86_64.tar.gz ] || { echo "run scripts/package.sh first" >&2; exit 1; }

inside() {
  cat <<'EOF'
set -euo pipefail
export HOSTRIX_ARCHIVE=/src/dist/hostrix-linux-x86_64.tar.gz HOSTRIX_START=0
export HOSTRIX_EMAIL=max@example.com HOSTRIX_PASSWORD='correct horse battery staple'
bash /src/scripts/install.sh > /tmp/first.log
grep -q "owner account: max@example.com" /tmp/first.log
grep -q "configuration made" /tmp/first.log

# Owners and modes.
[ "$(stat -c '%U:%G %a' /etc/hostrix/hostrix.toml)" = "root:hostrix 640" ]
[ "$(stat -c '%U:%G %a' /var/lib/hostrix)" = "hostrix:hostrix 750" ]
[ "$(stat -c '%a' /usr/local/bin/hostrixd)" = "755" ]
[ -f /usr/share/hostrix/dashboard/index.html ]
grep -q "^User=hostrix" /etc/systemd/system/hostrixd.service
[ "$(getent passwd hostrix | cut -d: -f7)" = /usr/sbin/nologin ]

# hostrixd answers as hostrix (without the installer's settings, which it
# would read as its own).
env -u HOSTRIX_ARCHIVE -u HOSTRIX_START -u HOSTRIX_EMAIL -u HOSTRIX_PASSWORD \
  runuser -u hostrix -- /usr/local/bin/hostrixd --config /etc/hostrix/hostrix.toml > /tmp/run.log 2>&1 &
pid=$!
for _ in $(seq 1 30); do curl -fsS http://127.0.0.1:7070/health >/dev/null 2>&1 && break; sleep 1; done
curl -fsS http://127.0.0.1:7070/health | grep -q '"ok"' || { cat /tmp/run.log >&2; exit 1; }
curl -fsS http://127.0.0.1:7070/ | grep -q 'id="hostrix"'
curl -fsS -X POST http://127.0.0.1:7070/v1/auth/sign-in -H 'content-type: application/json' \
  -d '{"email":"max@example.com","password":"correct horse battery staple"}' | grep -q '"token"'
kill "$pid"; wait "$pid" || true

# Again: an upgrade, the configuration kept.
echo "# mine" >> /etc/hostrix/hostrix.toml
HOSTRIX_EMAIL= bash /src/scripts/install.sh > /tmp/again.log
grep -q "configuration kept" /tmp/again.log
grep -q "# mine" /etc/hostrix/hostrix.toml

# An archive altered is refused.
mkdir -p /tmp/bad && cp /src/dist/SHA256SUMS /tmp/bad/
printf 'x' | cat /src/dist/hostrix-linux-x86_64.tar.gz - > /tmp/bad/hostrix-linux-x86_64.tar.gz
if HOSTRIX_ARCHIVE=/tmp/bad/hostrix-linux-x86_64.tar.gz HOSTRIX_EMAIL= bash /src/scripts/install.sh > /tmp/bad.log 2>&1; then
  echo "an altered archive was installed" >&2; exit 1
fi
grep -q "does not match its SHA256SUMS" /tmp/bad.log
echo "installed, running, upgraded, tampering refused"
EOF
}

proxies=(-e http_proxy -e https_proxy -e HTTP_PROXY -e HTTPS_PROXY -e no_proxy -e NO_PROXY)
for image in debian:trixie ubuntu:26.04; do
  echo "== $image"
  docker run --rm --network host "${proxies[@]}" -e DEBIAN_FRONTEND=noninteractive \
    -v "$PWD:/src:ro" "$image" \
    bash -c "apt-get update -qq && apt-get install -y -qq curl >/dev/null && $(inside)"
done

echo "== an unsupported system"
if docker run --rm --network host -v "$PWD:/src:ro" debian:bookworm \
  bash /src/scripts/install.sh > /tmp/hostrix-bookworm.log 2>&1; then
  echo "Debian 12 was accepted" >&2
  exit 1
fi
grep -q "installs on Debian 13 or Ubuntu 26.04" /tmp/hostrix-bookworm.log
echo "refused, as it should"
