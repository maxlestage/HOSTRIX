#!/usr/bin/env bash
# Tests scripts/install.sh on the real systems it supports, in containers:
# Debian 13 and Ubuntu 26.04 LTS. For each:
#
# - the installer runs from the archive of scripts/package.sh, the owner
#   account made, the service not started (no systemd in a container);
# - hostrixd then runs as the user hostrix: /health, the dashboard and the
#   sign-in of the owner answer;
# - the files have their owners and modes, the service its unit;
# - hostrix-agent applies the firewall (asked by HOSTRIX_FIREWALL=1) with
#   the nftables of the system, in a network namespace of its own (that of
#   the host is not touched), and bans an attacker read in the journal;
# - the installer runs again (an upgrade): the configuration stays;
# - a system it does not support, and an archive altered, are refused.
#
# Needs Docker, and the archive of this machine (dist/hostrix-linux-ARCH.tar.gz).
set -euo pipefail
cd "$(dirname "$0")/.."
archive=hostrix-linux-$(uname -m).tar.gz
[ -f "dist/$archive" ] || { echo "run scripts/package.sh first" >&2; exit 1; }

inside() {
  cat <<'EOF'
set -euo pipefail
# The programs of HOSTRIX run without the installer's settings, which they
# would read as their own configuration (HOSTRIX_<KEY>).
clean() { env -u HOSTRIX_ARCHIVE -u HOSTRIX_START -u HOSTRIX_EMAIL -u HOSTRIX_PASSWORD -u HOSTRIX_FIREWALL "$@"; }
archive=hostrix-linux-$(uname -m).tar.gz
export HOSTRIX_ARCHIVE=/src/dist/$archive HOSTRIX_START=0
export HOSTRIX_EMAIL=max@example.com HOSTRIX_PASSWORD='correct horse battery staple' HOSTRIX_FIREWALL=1
bash /src/scripts/install.sh > /tmp/first.log
grep -q "owner account: max@example.com" /tmp/first.log
grep -q "configuration made" /tmp/first.log

# Owners and modes.
[ "$(stat -c '%U:%G %a' /etc/hostrix/hostrix.toml)" = "root:hostrix 640" ]
[ "$(stat -c '%U:%G %a' /var/lib/hostrix)" = "hostrix:hostrix 750" ]
[ "$(stat -c '%a' /usr/local/bin/hostrixd)" = "755" ]
[ -f /usr/share/hostrix/dashboard/index.html ]
grep -q "^User=hostrix" /etc/systemd/system/hostrixd.service
grep -q "^CapabilityBoundingSet=$" /etc/systemd/system/hostrixd.service
grep -q "^ListenStream=443$" /etc/systemd/system/hostrixd.socket
grep -q "^CapabilityBoundingSet=CAP_NET_ADMIN" /etc/systemd/system/hostrix-agent.service

# A newer release is seen (here, in a folder).
mkdir -p /tmp/releases && echo 9.9.9 > /tmp/releases/VERSION
clean HOSTRIX_UPDATES__URL=file:///tmp/releases hostrix-agent --check-update | grep -q "HOSTRIX 9.9.9 is out"
# Nothing nobody signed is installed without being asked.
if clean HOSTRIX_UPDATES__URL=file:///tmp/releases hostrix-agent --update > /tmp/unsigned.log 2>&1; then
  echo "an unsigned release was installed" >&2; exit 1
fi
grep -q -- "--allow-unsigned" /tmp/unsigned.log
[ "$(getent passwd hostrix | cut -d: -f7)" = /usr/sbin/nologin ]

# hostrixd answers as hostrix.
clean runuser -u hostrix -- /usr/local/bin/hostrixd --config /etc/hostrix/hostrix.toml > /tmp/run.log 2>&1 &
pid=$!
for _ in $(seq 1 30); do curl -fsS http://127.0.0.1:7070/health >/dev/null 2>&1 && break; sleep 1; done
curl -fsS http://127.0.0.1:7070/health | grep -q '"ok"' || { cat /tmp/run.log >&2; exit 1; }
curl -fsS http://127.0.0.1:7070/ | grep -q 'id="hostrix"'
curl -fsS -X POST http://127.0.0.1:7070/v1/auth/sign-in -H 'content-type: application/json' \
  -d '{"email":"max@example.com","password":"correct horse battery staple"}' | grep -q '"token"'
kill "$pid"; wait "$pid" || true

# The firewall, by hostrix-agent: the journal of the SSH server played by
# a stand-in, the rules applied in a network namespace of their own.
grep -q "firewall on: SSH (22), 80 and 443" /tmp/first.log
cat > /usr/local/bin/journalctl <<'JOURNAL'
#!/bin/sh
for i in 1 2 3 4 5; do echo "Failed password for root from 203.0.113.5 port 4000$i ssh2"; done
exec sleep 600
JOURNAL
chmod +x /usr/local/bin/journalctl
clean unshare -n sh -c '
  hostrix-agent --config /etc/hostrix/hostrix.toml > /tmp/agent.log 2>&1 &
  for _ in $(seq 1 40); do
    nft list set inet hostrix banned4 2>/dev/null | grep -q 203.0.113.5 && break
    sleep 0.25
  done
  nft list table inet hostrix > /tmp/table.txt 2>&1
  kill $! 2>/dev/null || true
'
rm /usr/local/bin/journalctl
grep -q "policy drop" /tmp/table.txt || { cat /tmp/agent.log /tmp/table.txt >&2; exit 1; }
grep -q "tcp dport { 22, 80, 443 } accept" /tmp/table.txt
grep -q "203.0.113.5 timeout" /tmp/table.txt || { cat /tmp/agent.log /tmp/table.txt >&2; exit 1; }
grep -q '"address": "203.0.113.5"' /var/lib/hostrix-agent/bans.json

# Again: an upgrade, the configuration kept.
echo "# mine" >> /etc/hostrix/hostrix.toml
HOSTRIX_EMAIL= bash /src/scripts/install.sh > /tmp/again.log
grep -q "configuration kept" /tmp/again.log
grep -q "# mine" /etc/hostrix/hostrix.toml

# An archive altered is refused.
mkdir -p /tmp/bad && cp /src/dist/SHA256SUMS /tmp/bad/
printf 'x' | cat "/src/dist/$archive" - > "/tmp/bad/$archive"
if HOSTRIX_ARCHIVE=/tmp/bad/$archive HOSTRIX_EMAIL= bash /src/scripts/install.sh > /tmp/bad.log 2>&1; then
  echo "an altered archive was installed" >&2; exit 1
fi
grep -q "does not match its SHA256SUMS" /tmp/bad.log
echo "installed, running, firewall applied, upgraded, tampering refused"
EOF
}

proxies=(-e http_proxy -e https_proxy -e HTTP_PROXY -e HTTPS_PROXY -e no_proxy -e NO_PROXY)
for image in debian:trixie ubuntu:26.04; do
  echo "== $image"
  # NET_ADMIN and SYS_ADMIN: for nft, in a namespace of its own (unshare -n).
  docker run --rm --network host --cap-add NET_ADMIN --cap-add SYS_ADMIN \
    "${proxies[@]}" -e DEBIAN_FRONTEND=noninteractive \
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
