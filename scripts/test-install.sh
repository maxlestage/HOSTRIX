#!/usr/bin/env bash
# Tests scripts/install.sh on the systems of the VPS providers, in containers
# side by side: those of SYSTEMS below, or the images given. For each:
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
# - a machine becomes a node with the line of its server, and is heard;
# - the server moves (--move-out, HOSTRIX_MOVE_IN) to an empty one: its owner
#   signs in there, with the configuration it had;
# - an archive altered is refused, and so is an update that nobody signed, or
#   that another key did.
#
# A system without the GNU C library, and one too old, are refused.
#
# Needs Docker, and the archive of this machine (dist/hostrix-linux-ARCH.tar.gz).
set -euo pipefail
cd "$(dirname "$0")/.."
archive=hostrix-linux-$(uname -m).tar.gz
[ -f "dist/$archive" ] || { echo "run scripts/package.sh first" >&2; exit 1; }

inside() {
  cat <<'EOF'
set -Eeuo pipefail
trap 'echo "failed: line $LINENO: $BASH_COMMAND" >&2' ERR
# The programs of HOSTRIX run without the installer's settings, which they
# would read as their own configuration (HOSTRIX_<KEY>).
clean() { env -u HOSTRIX_ARCHIVE -u HOSTRIX_START -u HOSTRIX_EMAIL -u HOSTRIX_PASSWORD -u HOSTRIX_FIREWALL "$@"; }
# hostrixd answers as hostrix, on ports of this container's own (they share
# the network of the host): its page, its owner.
answers() {
  clean HOSTRIX_API__LISTEN=127.0.0.1:$PORT HOSTRIX_PROXY__HTTP_PORT=$((PORT + 100)) \
    HOSTRIX_PROXY__HTTPS_PORT=$((PORT + 200)) \
    runuser -u hostrix -- sh -c "echo \$\$ > /tmp/hostrixd.\$PORT; exec /usr/local/bin/hostrixd --config /etc/hostrix/hostrix.toml" > /tmp/run.log 2>&1 &
  for _ in $(seq 1 60); do curl --noproxy '*' -fsS http://127.0.0.1:$PORT/health >/dev/null 2>&1 && break; sleep 1; done
  curl --noproxy '*' -fsS http://127.0.0.1:$PORT/health > /tmp/health || { cat /tmp/run.log >&2; exit 1; }
  grep -q '"ok"' /tmp/health
  curl --noproxy '*' -fsS http://127.0.0.1:$PORT/ > /tmp/page
  grep -q 'id="hostrix"' /tmp/page
  if [ -n "${FIRST:-}" ]; then
    curl --noproxy '*' -fsS -X POST http://127.0.0.1:$PORT/v1/setup -H 'content-type: application/json' \
      -d "$FIRST" > /tmp/made || { cat /tmp/run.log >&2; exit 1; }
  fi
  curl --noproxy '*' -fsS -X POST http://127.0.0.1:$PORT/v1/auth/sign-in -H 'content-type: application/json' \
    -d '{"email":"max@example.com","password":"correct horse battery staple"}' > /tmp/signed
  grep -q '"token"' /tmp/signed
  # Its own number, not that of what started it: it must be gone.
  kill "$(cat /tmp/hostrixd.$PORT)"; wait || true
}
archive=hostrix-linux-$(uname -m).tar.gz
export HOSTRIX_ARCHIVE=/src/dist/$archive HOSTRIX_START=0
export HOSTRIX_EMAIL=max@example.com HOSTRIX_PASSWORD='correct horse battery staple' HOSTRIX_FIREWALL=1
bash /src/scripts/install.sh > /tmp/first.log
grep -q "owner account: max@example.com" /tmp/first.log
grep -q "configuration made" /tmp/first.log
# The account is there: no link to make the first one.
if grep -q "#setup=" /tmp/first.log; then
  echo "a link for the first account, that is there" >&2; exit 1
fi

# Owners and modes.
[ "$(stat -c '%U:%G %a' /etc/hostrix/hostrix.toml)" = "root:hostrix 640" ]
[ "$(stat -c '%U:%G %a' /var/lib/hostrix)" = "hostrix:hostrix 750" ]
[ "$(stat -c '%a' /usr/local/bin/hostrixd)" = "755" ]
[ -f /usr/share/hostrix/dashboard/index.html ]
# Without it, the Node.js that HOSTRIX installs does not start.
[ -n "$(ls /usr/lib*/libatomic.so.1 /usr/lib/*-linux-gnu/libatomic.so.1 2>/dev/null || true)" ]
grep -q "^User=hostrix" /etc/systemd/system/hostrixd.service
grep -q "^CapabilityBoundingSet=$" /etc/systemd/system/hostrixd.service
grep -q -- "--machines$" /etc/systemd/system/hostrix-machines.service
grep -q "^ListenStream=443$" /etc/systemd/system/hostrixd.socket
grep -q "^CapabilityBoundingSet=CAP_NET_ADMIN" /etc/systemd/system/hostrix-agent.service

# A newer release is seen (here, in a folder).
mkdir -p /tmp/releases && echo 9.9.9 > /tmp/releases/VERSION
clean HOSTRIX_UPDATES__URL=file:///tmp/releases hostrix-agent --check-update | grep -q "HOSTRIX 9.9.9 is out"
# It is not installed: nobody signed it, then another key did (this server knows
# the key of HOSTRIX), then no key is known to check it with.
not_updated() {
  local why="$1"; shift
  if clean HOSTRIX_UPDATES__URL=file:///tmp/releases hostrix-agent "$@" --update > /tmp/update.log 2>&1; then
    echo "a release was installed that should not be: $why" >&2; exit 1
  fi
  grep -q -- "$why" /tmp/update.log || { cat /tmp/update.log >&2; exit 1; }
}
sed 's/"version": "[^"]*"/"version": "9.9.9"/' /src/dist/RELEASE > /tmp/releases/RELEASE
not_updated "RELEASE.sig"
printf '%0128d' 7 > /tmp/releases/RELEASE.sig
not_updated "its signature is of no key known here"
sed 's/^public_keys = .*/public_keys = []/' /etc/hostrix/hostrix.toml > /tmp/no-key.toml
not_updated "--allow-unsigned" --config /tmp/no-key.toml
case "$(getent passwd hostrix | cut -d: -f7)" in */nologin) ;; *) echo "hostrix may log in" >&2; exit 1 ;; esac

answers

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

# Again, with the address of a server that has no name: what tells it is a
# program of the system, here one that says what the test wants.
mkdir -p /tmp/route
says() { printf '#!/bin/sh\necho "1.1.1.1 via 192.0.2.1 dev eth0 src %s uid 0"\n' "$1" > /tmp/route/ip; chmod +x /tmp/route/ip; }
says 172.20.0.5
if PATH="/tmp/route:$PATH" HOSTRIX_DOMAIN=ip bash /src/scripts/install.sh > /tmp/private.log 2>&1; then
  echo "published at a private address" >&2; exit 1
fi
grep -q "your provider shows it" /tmp/private.log
says 203.0.113.5
PATH="/tmp/route:$PATH" HOSTRIX_DOMAIN=ip bash /src/scripts/install.sh > /tmp/address.log 2>&1 || { cat /tmp/address.log >&2; exit 1; }
grep -q '^public_url = "https://203.0.113.5"' /etc/hostrix/hostrix.toml
grep -q '^acme_email = "max@example.com"' /etc/hostrix/hostrix.toml
[ "$(stat -c '%U:%G %a' /etc/hostrix/hostrix.toml)" = "root:hostrix 640" ]
# What was said is not changed.
HOSTRIX_DOMAIN=other.example.com bash /src/scripts/install.sh > /tmp/other.log 2>&1
grep -q '^public_url = "https://203.0.113.5"' /etc/hostrix/hostrix.toml

# The server moves: out of here, everything lost, then back on an empty one.
# As the user hostrix, whose folder this is.
hostrixd_as() { clean HOSTRIX_MOVE_PASSPHRASE="a passphrase to move" runuser -u hostrix -- /usr/local/bin/hostrixd --config /etc/hostrix/hostrix.toml "$@"; }
hostrixd_as --move-out /var/lib/hostrix/move > /tmp/out.log 2>&1 || { cat /tmp/out.log >&2; exit 1; }
cp -R /var/lib/hostrix/move /root/hostrix-move
rm -rf /var/lib/hostrix /etc/hostrix
says 203.0.113.9
PATH="/tmp/route:$PATH" HOSTRIX_EMAIL= HOSTRIX_MOVE_IN=/root/hostrix-move HOSTRIX_MOVE_PASSPHRASE="a passphrase to move" \
  bash /src/scripts/install.sh > /tmp/moved.log 2>&1 || { cat /tmp/moved.log >&2; exit 1; }
grep -q "server brought here" /tmp/moved.log
grep -q '^public_url = "https://203.0.113.9"' /etc/hostrix/hostrix.toml
grep -q "# mine" /etc/hostrix/hostrix.toml
[ "$(stat -c '%U:%G %a' /etc/hostrix/hostrix.toml)" = "root:hostrix 640" ]
[ ! -e /var/lib/hostrix/move-in ]
answers
# Never over a server that is there.
if HOSTRIX_EMAIL= HOSTRIX_MOVE_IN=/root/hostrix-move HOSTRIX_MOVE_PASSPHRASE="a passphrase to move" \
  bash /src/scripts/install.sh > /tmp/over.log 2>&1; then
  echo "a server was overwritten" >&2; exit 1
fi
grep -q "nothing is brought over it" /tmp/over.log

# A new server, nobody named: it ends with the link of the first account, of
# which only the hash is kept, and the account is made with it.
rm -rf /var/lib/hostrix /etc/hostrix
HOSTRIX_EMAIL= HOSTRIX_PASSWORD= bash /src/scripts/install.sh > /tmp/link.log
grep -q '#setup=hxf_' /tmp/link.log || { cat /tmp/link.log >&2; exit 1; }
# An address and nobody to type a password: a link too, the only one that works now.
HOSTRIX_PASSWORD= bash /src/scripts/install.sh > /tmp/link.log
token=$(sed -n 's/.*#setup=\(hxf_[A-Za-z0-9_-]*\)$/\1/p' /tmp/link.log)
[ -n "$token" ] || { cat /tmp/link.log >&2; exit 1; }
if grep -rq "$token" /var/lib/hostrix /etc/hostrix; then
  echo "the link of the first account is kept as it is" >&2; exit 1
fi
FIRST="{\"token\":\"$token\",\"email\":\"max@example.com\",\"name\":\"Max\",\"password\":\"correct horse battery staple\"}"
answers
FIRST=

# A machine joins as a node, by the line its server gives: this server, moved
# aside for the machine to be a new one, at an address of its own authority.
mkdir -p /srv/control && cp /etc/hostrix/hostrix.toml /srv/control/hostrix.toml
HTTPS=$((PORT + 300))
mv /var/lib/hostrix /srv/control/data
chown -R hostrix:hostrix /srv/control
rm -rf /etc/hostrix /usr/local/bin/hostrix-node
clean HOSTRIX_API__LISTEN=127.0.0.1:$PORT HOSTRIX_PROXY__HTTP_PORT=$((PORT + 100)) HOSTRIX_PROXY__HTTPS_PORT=$HTTPS \
  HOSTRIX_PATHS__DATA_DIR=/srv/control/data HOSTRIX_CLUSTER__ENABLED=true \
  HOSTRIX_API__PUBLIC_URL=https://127.0.0.1 HOSTRIX_PROXY__CERTIFICATES=local \
  runuser -u hostrix -- sh -c 'echo $$ > /tmp/control.pid; exec /usr/local/bin/hostrixd --config /srv/control/hostrix.toml' > /tmp/control.log 2>&1 &
export CURL_CA_BUNDLE=/srv/control/data/ssl/local-authority.pem
for _ in $(seq 1 60); do curl --noproxy '*' -fsS https://127.0.0.1:$HTTPS/health >/dev/null 2>&1 && break; sleep 1; done
control() { curl --noproxy '*' -sS "http://127.0.0.1:$PORT$1" -H 'content-type: application/json' "${@:2}"; }
session=$(control /v1/auth/sign-in -d '{"email":"max@example.com","password":"correct horse battery staple"}' | sed -n 's/.*"token":"\([^"]*\)".*/\1/p')
[ -n "$session" ] || { cat /tmp/control.log >&2; exit 1; }
control /v1/nodes/invitations -H "authorization: Bearer $session" -d '{"name":"paris-1"}' > /tmp/line
line=$(sed -n 's/.*HOSTRIX_JOIN=127.0.0.1\/\(hxn_[A-Za-z0-9_-]*\) bash.*/\1/p' /tmp/line)
[ -n "$line" ] || { cat /tmp/line >&2; exit 1; }
join() { NO_PROXY='*' HOSTRIX_EMAIL= HOSTRIX_JOIN="127.0.0.1:$HTTPS/$1" bash /src/scripts/install.sh; }
if join hxn_wrong > /tmp/wrong.log 2>&1; then
  echo "a machine nobody awaits has joined" >&2; exit 1
fi
grep -q "refused: .*no longer works" /tmp/wrong.log || { cat /tmp/wrong.log >&2; exit 1; }
join "$line" > /tmp/join.log 2>&1 || { cat /tmp/join.log /tmp/control.log >&2; exit 1; }
[ "$(stat -c '%U:%G %a' /etc/hostrix/node.json)" = "root:hostrix 640" ]
[ "$(stat -c '%U:%G %a' /var/lib/hostrix-node)" = "hostrix:hostrix 750" ]
[ ! -e /var/lib/hostrix ] && [ ! -e /etc/hostrix/hostrix.toml ] || { echo "a node has what a server has" >&2; exit 1; }
grep -q '^ExecStart=/usr/local/bin/hostrix-node' /etc/systemd/system/hostrix-node.service
# As its service starts it.
clean runuser -u hostrix -- sh -c 'set -a; . /etc/hostrix/node.env; echo $$ > /tmp/node.pid; exec /usr/local/bin/hostrix-node --data-dir /var/lib/hostrix-node' > /tmp/node.log 2>&1 &
for _ in $(seq 1 60); do
  control /v1/nodes -H "authorization: Bearer $session" > /tmp/nodes
  grep -q '"state":"online"' /tmp/nodes && break
  sleep 0.5
done
grep -q '"state":"online"' /tmp/nodes || { cat /tmp/nodes /tmp/node.log /tmp/control.log >&2; exit 1; }
kill "$(cat /tmp/node.pid)" "$(cat /tmp/control.pid)"; wait || true
unset CURL_CA_BUNDLE

# An archive altered is refused.
mkdir -p /tmp/bad && cp /src/dist/SHA256SUMS /tmp/bad/
printf 'x' | cat "/src/dist/$archive" - > "/tmp/bad/$archive"
if HOSTRIX_ARCHIVE=/tmp/bad/$archive HOSTRIX_EMAIL= bash /src/scripts/install.sh > /tmp/bad.log 2>&1; then
  echo "an altered archive was installed" >&2; exit 1
fi
grep -q "does not match its SHA256SUMS" /tmp/bad.log

# Downloaded, a release is installed only when it is signed with the key given,
# and is the one described; on the systems whose openssl is too old for it too.
release=/tmp/release && mkdir $release && cp /src/dist/SHA256SUMS "/src/dist/$archive" $release/
download() { env -u HOSTRIX_ARCHIVE HOSTRIX_URL=file://$release "$@" HOSTRIX_EMAIL= bash /src/scripts/install.sh; }
refused() {
  if download HOSTRIX_KEY="$2" > /tmp/signed.log 2>&1; then echo "installed: $1" >&2; exit 1; fi
  grep -q "$1" /tmp/signed.log || { cat /tmp/signed.log >&2; exit 1; }
}
key=$(cat /signed/key)
cp /signed/true/* $release/
download HOSTRIX_KEY="$key" > /tmp/signed.log 2>&1 || { cat /tmp/signed.log >&2; exit 1; }
grep -q "release checked" /tmp/signed.log
refused "not signed with the key" "$(printf '0%.0s' $(seq 64))"
cp /signed/another/RELEASE $release/
refused "not signed with the key" "$key"
cp /signed/another/RELEASE.sig $release/
refused "not the one the release describes" "$key"
rm $release/RELEASE.sig
refused "RELEASE.sig cannot be downloaded" "$key"
echo "installed, running, firewall applied, upgraded, moved, tampering refused, signature checked"
EOF
}

proxies=(-e http_proxy -e https_proxy -e HTTP_PROXY -e HTTPS_PROXY -e no_proxy -e NO_PROXY)
SYSTEMS=(debian:bookworm debian:trixie ubuntu:22.04 ubuntu:24.04 ubuntu:26.04
  almalinux:8 almalinux:9 almalinux:10 fedora:latest amazonlinux:2023
  opensuse/leap:15.6 archlinux:latest)
[ $# -eq 0 ] || SYSTEMS=("$@")
logs=$(mktemp -d)
trap 'rm -rf "$logs"' EXIT

# A release signed with a key of this test, and another that describes another
# archive.
signed="$logs/signed" && mkdir "$signed" "$signed/true" "$signed/another"
openssl genpkey -algorithm ed25519 -out "$logs/release.pem"
openssl pkey -in "$logs/release.pem" -pubout -outform DER | tail -c 32 | od -An -tx1 | tr -d ' \n' > "$signed/key"
for one in true another; do
  sum=$(sha256sum "dist/$archive" | cut -d' ' -f1)
  [ "$one" = true ] || sum=$(printf 'f%.0s' $(seq 64))
  printf '{ "archive_sha256": "%s" }' "$sum" > "$signed/$one/RELEASE"
  { printf 'hostrix release\n'; cat "$signed/$one/RELEASE"; } > "$logs/message"
  openssl pkeyutl -sign -rawin -inkey "$logs/release.pem" -in "$logs/message" |
    od -An -tx1 | tr -d ' \n' > "$signed/$one/RELEASE.sig"
done
chmod -R a+rX "$logs"

try() {
  local image="$1" port="$2" first=""
  case "$image" in
    # Its list of packages is not in the image.
    *archlinux*) first="pacman -Syu --noconfirm >/dev/null 2>&1;" ;;
  esac
  # NET_ADMIN and SYS_ADMIN: for nft, in a namespace of its own (unshare -n).
  docker run --rm --network host --cap-add NET_ADMIN --cap-add SYS_ADMIN \
    --security-opt apparmor=unconfined "${proxies[@]}" -e PORT="$port" \
    -v "$PWD:/src:ro" -v "$signed:/signed:ro" "$image" bash -c "$first$(inside)"
}

# Four at a time: each compiles nothing, but installs and hashes.
port=7170
running=0
for image in "${SYSTEMS[@]}"; do
  # Not made for ARM64.
  if [ "$image" = archlinux:latest ] && [ "$(uname -m)" != x86_64 ]; then continue; fi
  port=$((port + 1))
  log="$logs/$port"
  echo "$image" > "$log.name"
  (try "$image" "$port" > "$log" 2>&1 && echo ok > "$log.done") &
  running=$((running + 1))
  if [ "$running" -ge 4 ]; then
    wait -n || true
    running=$((running - 1))
  fi
done
wait
failed=0
for name in "$logs"/*.name; do
  log="${name%.name}"
  if [ -f "$log.done" ]; then
    echo "== $(cat "$name"): $(tail -n 1 "$log")"
  else
    failed=1
    echo "== $(cat "$name"): FAILED" >&2
    tail -n 60 "$log" >&2
  fi
done
[ "$failed" = 0 ] || exit 1
[ $# -eq 0 ] || exit 0

refused() {
  local image="$1" why="$2" first="$3"
  if docker run --rm --network host "${proxies[@]}" -v "$PWD:/src:ro" "$image" \
    sh -c "$first bash /src/scripts/install.sh" > "$logs/refused" 2>&1; then
    echo "$image was accepted" >&2
    exit 1
  fi
  grep -q "$why" "$logs/refused" || { cat "$logs/refused" >&2; exit 1; }
  echo "== $image: refused, as it should ($why)"
}
refused alpine:latest "needs the GNU C library" "apk add -q bash;"
refused centos:7 "too old: glibc 2.17" ""
