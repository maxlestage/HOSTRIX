#!/usr/bin/env bash
#
# install.sh — installs HOSTRIX on a server, in one command:
#
#   curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh | sudo bash
#
# On Debian 13 or Ubuntu 26.04 LTS (x86_64 or ARM64). It installs what HOSTRIX needs (bubblewrap: the sandbox of builds),
# makes the user `hostrix`, installs hostrixd, hostrix-agent and the
# dashboard, the configuration (/etc/hostrix/hostrix.toml, never
# overwritten) and the services hostrixd (its ports held by systemd:
# hostrixd.socket) and hostrix-agent (the firewall, off until asked; the
# updates: hostrix-agent --update), then starts them. Run again, it
# upgrades HOSTRIX and keeps everything else.
#
# Settings, by variables (sudo -E, or before bash: `... | sudo VAR=x bash`):
#   HOSTRIX_EMAIL=you@example.com   also creates the owner account (the
#                                   password is asked, or read from
#                                   HOSTRIX_PASSWORD)
#   HOSTRIX_NAME="Your name"        its name (Owner by default)
#   HOSTRIX_DOCKER=1                also installs Docker, for applications
#                                   in containers
#   HOSTRIX_FIREWALL=1              turns the firewall on in a new
#                                   configuration (SSH, 80 and 443 only)
#   HOSTRIX_ARCHIVE=/path.tar.gz    installs this archive (made by
#                                   scripts/package.sh) instead of downloading
#   HOSTRIX_URL=https://…           where the archive and its SHA256SUMS are
#   HOSTRIX_START=0                 installs without starting the service
#   HOSTRIX_ANY_OS=1                tries on another system, at your own risk
#   HOSTRIX_ROOT=/dir               installs under /dir only: no package, no
#                                   user, no service (tests)
set -euo pipefail

# The settings of this script, read once then taken out of the environment:
# hostrixd reads HOSTRIX_<SECTION>__<KEY> as its own configuration, and the
# password must reach no other program.
ROOT="${HOSTRIX_ROOT:-}"
URL="${HOSTRIX_URL:-https://github.com/maxlestage/HOSTRIX/releases/latest/download}"
GIVEN_ARCHIVE="${HOSTRIX_ARCHIVE:-}"
EMAIL="${HOSTRIX_EMAIL:-}"
OWNER_NAME="${HOSTRIX_NAME:-Owner}"
PASSWORD="${HOSTRIX_PASSWORD:-}"
WITH_DOCKER="${HOSTRIX_DOCKER:-0}"
WITH_FIREWALL="${HOSTRIX_FIREWALL:-0}"
START="${HOSTRIX_START:-1}"
ANY_OS="${HOSTRIX_ANY_OS:-0}"
unset HOSTRIX_ROOT HOSTRIX_URL HOSTRIX_ARCHIVE HOSTRIX_EMAIL HOSTRIX_NAME \
  HOSTRIX_PASSWORD HOSTRIX_DOCKER HOSTRIX_FIREWALL HOSTRIX_START HOSTRIX_ANY_OS
ARCHIVE=hostrix-linux-$(uname -m)
BIN="$ROOT/usr/local/bin"
SHARE="$ROOT/usr/share/hostrix"
ETC="$ROOT/etc/hostrix"
DATA="$ROOT/var/lib/hostrix"
UNIT="$ROOT/etc/systemd/system/hostrixd.service"
AGENT_UNIT="$ROOT/etc/systemd/system/hostrix-agent.service"
SOCKET_UNIT="$ROOT/etc/systemd/system/hostrixd.socket"
CONFIG=/etc/hostrix/hostrix.toml

say()  { printf '\033[1;32m[hostrix]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[hostrix]\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[1;31m[hostrix]\033[0m %s\n' "$*" >&2; exit 1; }

# Whether this is a real installation (not under HOSTRIX_ROOT).
real() { [ -z "$ROOT" ]; }

check_system() {
  if real && [ "$(id -u)" -ne 0 ]; then
    die "run it as root: curl -fsSL … | sudo bash"
  fi
  case "$(uname -m)" in
    x86_64 | aarch64) ;;
    *) die "HOSTRIX is built for x86_64 and ARM64 only, not $(uname -m)" ;;
  esac
  local id="" version="" pretty=""
  if [ -r /etc/os-release ]; then
    # Read apart: the file sets NAME, VERSION… which must not leak here.
    # shellcheck disable=SC1091
    id=$(. /etc/os-release && echo "${ID:-}")
    # shellcheck disable=SC1091
    version=$(. /etc/os-release && echo "${VERSION_ID:-}")
    # shellcheck disable=SC1091
    pretty=$(. /etc/os-release && echo "${PRETTY_NAME:-}")
  fi
  case "$id:$version" in
    debian:13 | ubuntu:26.04) say "system: ${pretty:-$id $version}" ;;
    *)
      if [ "$ANY_OS" = 1 ]; then
        warn "system $id $version not supported: going on (HOSTRIX_ANY_OS=1)"
      else
        die "HOSTRIX installs on Debian 13 or Ubuntu 26.04 LTS, not ${pretty:-$id $version} (HOSTRIX_ANY_OS=1 to try anyway)"
      fi
      ;;
  esac
}

install_packages() {
  real || return 0
  say "packages"
  export DEBIAN_FRONTEND=noninteractive
  local packages=(ca-certificates curl tar nftables bubblewrap)
  if [ "$WITH_DOCKER" = 1 ]; then
    packages+=(docker.io)
  fi
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends "${packages[@]}" >/dev/null
  if [ "$WITH_DOCKER" = 1 ] && [ -d /run/systemd/system ]; then
    systemctl enable --now docker >/dev/null
  fi
}

make_user() {
  real || return 0
  if ! id hostrix >/dev/null 2>&1; then
    say "user hostrix"
    useradd --system --home-dir /var/lib/hostrix --no-create-home \
      --shell /usr/sbin/nologin --user-group hostrix
  fi
  # Applications in containers: the user reaches the Docker socket.
  if getent group docker >/dev/null 2>&1; then
    usermod -aG docker hostrix
  fi
}

# The archive to install, checked: its path.
fetch_archive() {
  local work="$1"
  if [ -n "$GIVEN_ARCHIVE" ]; then
    [ -f "$GIVEN_ARCHIVE" ] || die "$GIVEN_ARCHIVE does not exist"
    cp "$GIVEN_ARCHIVE" "$work/$ARCHIVE.tar.gz"
    local sums
    sums="$(dirname "$GIVEN_ARCHIVE")/SHA256SUMS"
    if [ -f "$sums" ]; then
      cp "$sums" "$work/SHA256SUMS"
    else
      warn "no SHA256SUMS next to $GIVEN_ARCHIVE: not checked"
      return 0
    fi
  else
    say "download from $URL"
    curl -fsSL --retry 3 -o "$work/$ARCHIVE.tar.gz" "$URL/$ARCHIVE.tar.gz" ||
      die "the archive cannot be downloaded from $URL"
    curl -fsSL --retry 3 -o "$work/SHA256SUMS" "$URL/SHA256SUMS" ||
      die "its SHA256SUMS cannot be downloaded from $URL"
  fi
  (cd "$work" && grep " $ARCHIVE.tar.gz\$" SHA256SUMS | sha256sum -c --status) ||
    die "the archive does not match its SHA256SUMS: not installed"
  say "archive checked (SHA-256)"
}

# Replaces the folder $2 by $1 at once.
swap_dir() {
  local new="$1" target="$2"
  rm -rf "$target.new"
  cp -R "$new" "$target.new"
  if [ -d "$target" ]; then
    rm -rf "$target.old"
    mv "$target" "$target.old"
  fi
  mv "$target.new" "$target"
  rm -rf "$target.old"
}

install_files() {
  local from="$1"
  say "HOSTRIX $(cat "$from/VERSION" 2>/dev/null || echo '?')"
  mkdir -p "$BIN" "$SHARE" "$ETC" "$DATA" "$(dirname "$UNIT")"
  # Next to the old ones, then in their place: a running hostrixd keeps its file.
  for program in hostrixd hostrix-agent; do
    install -m 0755 "$from/$program" "$BIN/$program.new"
    mv -f "$BIN/$program.new" "$BIN/$program"
  done
  swap_dir "$from/dashboard" "$SHARE/dashboard"
  install -m 0644 "$from/hostrix.example.toml" "$SHARE/hostrix.example.toml"
  if [ -f "$ETC/hostrix.toml" ]; then
    say "configuration kept: /etc/hostrix/hostrix.toml"
  else
    install -m 0640 "$from/hostrix.example.toml" "$ETC/hostrix.toml"
    say "configuration made: /etc/hostrix/hostrix.toml"
    if [ "$WITH_FIREWALL" = 1 ]; then
      firewall_on
    fi
  fi
  install -m 0644 "$from/hostrixd.service" "$UNIT"
  install -m 0644 "$from/hostrixd.socket" "$SOCKET_UNIT"
  install -m 0644 "$from/hostrix-agent.service" "$AGENT_UNIT"
  chmod 0750 "$DATA"
  if real; then
    chown root:hostrix "$ETC/hostrix.toml"
    chown hostrix:hostrix "$DATA"
  fi
}

# Turns the firewall on in the configuration just made, with the ports the
# SSH server listens on: the server must stay reachable.
firewall_on() {
  local ports=""
  if command -v sshd >/dev/null 2>&1; then
    ports=$(sshd -T 2>/dev/null | awk '$1 == "port" { print $2 }' | sort -un | paste -sd, - | sed 's/,/, /g')
  fi
  ports="${ports:-22}"
  sed -i -e '/^\[firewall\]/,/^\[/ s/^enabled = false/enabled = true/' \
    -e "/^\[firewall\]/,/^\[/ s/^ssh_ports = .*/ssh_ports = [$ports]/" "$ETC/hostrix.toml"
  say "firewall on: SSH ($ports), 80 and 443 let in"
}

# Runs hostrixd as the user hostrix (as is under HOSTRIX_ROOT).
as_hostrix() {
  if real; then
    runuser -u hostrix -- "$BIN/hostrixd" --config "$CONFIG" "$@"
  else
    "$BIN/hostrixd" --config "$ETC/hostrix.toml" "$@"
  fi
}

check_config() {
  as_hostrix --check-config >/dev/null || die "the configuration does not hold: hostrixd --config $CONFIG --check-config"
  "$BIN/hostrix-agent" --config "$ETC/hostrix.toml" --state-dir "$ROOT/var/lib/hostrix-agent" \
    --print-firewall >/dev/null || die "the firewall does not hold: hostrix-agent --print-firewall"
  say "configuration checked"
}

make_owner() {
  [ -n "$EMAIL" ] || return 0
  local password="$PASSWORD"
  if [ -z "$password" ]; then
    [ -r /dev/tty ] || die "HOSTRIX_EMAIL needs HOSTRIX_PASSWORD when nobody can type it"
    read -r -s -p "Password of $EMAIL (12 characters or more): " password </dev/tty
    echo
  fi
  if printf '%s\n' "$password" | as_hostrix --create-owner "$EMAIL" --name "$OWNER_NAME" >/dev/null; then
    say "owner account: $EMAIL"
  else
    warn "the owner account was not made (it may exist already)"
  fi
}

start_service() {
  if ! real || [ "$START" = 0 ]; then
    say "service installed, not started"
    return 0
  fi
  if [ ! -d /run/systemd/system ]; then
    warn "no systemd here: start it with   runuser -u hostrix -- hostrixd --config $CONFIG"
    return 0
  fi
  systemctl daemon-reload
  systemctl enable hostrix-agent hostrixd.socket hostrixd >/dev/null 2>&1
  # The firewall first (when on), then HOSTRIX.
  systemctl restart hostrix-agent
  if systemctl is-active --quiet hostrixd.socket; then
    # A new version replaces the old one; the ports stay open meanwhile.
    systemctl restart hostrixd
  else
    # The ports go to systemd (an older hostrixd listened on them itself).
    systemctl stop hostrixd
    systemctl start hostrixd.socket
    systemctl start hostrixd
  fi
  local listen
  listen=$(awk -F'"' '/^listen *=/{ print $2; exit }' "$ETC/hostrix.toml" 2>/dev/null)
  listen="${listen:-127.0.0.1:7070}"
  for _ in $(seq 1 30); do
    if curl -fsS "http://$listen/health" >/dev/null 2>&1; then
      say "hostrixd is running (http://$listen)"
      return 0
    fi
    sleep 1
  done
  die "hostrixd did not answer: journalctl -u hostrixd"
}

firewall_state() {
  if awk '/^\[firewall\]/{ f = 1; next } /^\[/{ f = 0 } f && /^enabled *= *true/{ found = 1 } END { exit !found }' "$ETC/hostrix.toml"; then
    echo "on (hostrix-agent --print-firewall; journalctl -u hostrix-agent)"
  else
    echo "off: enabled = true in [firewall], then systemctl reload hostrix-agent"
  fi
}

main() {
  check_system
  install_packages
  make_user
  local work
  work=$(mktemp -d)
  trap 'rm -rf "${work:-}"' EXIT
  fetch_archive "$work"
  tar -C "$work" -xzf "$work/$ARCHIVE.tar.gz"
  [ -x "$work/$ARCHIVE/hostrixd" ] || die "the archive holds no hostrixd"
  install_files "$work/$ARCHIVE"
  check_config
  # Before the service starts: the database is free.
  if real && [ -d /run/systemd/system ] && systemctl is-active --quiet hostrixd; then
    [ -z "$EMAIL" ] || systemctl stop hostrixd
  fi
  make_owner
  start_service
  cat <<EOF

HOSTRIX is installed.
  configuration  /etc/hostrix/hostrix.toml   (then: systemctl reload hostrixd)
  data           /var/lib/hostrix
  journal        journalctl -u hostrixd -f
  firewall       $(firewall_state)
  dashboard      from your computer: ssh -L 7070:127.0.0.1:7070 <server>
                 then http://localhost:7070
EOF
  if [ -z "$EMAIL" ]; then
    cat <<EOF
  first account  sudo runuser -u hostrix -- hostrixd --config $CONFIG --create-owner you@example.com
                 (the service stopped meanwhile: systemctl stop hostrixd)
EOF
  fi
}

main "$@"
