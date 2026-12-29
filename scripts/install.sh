#!/usr/bin/env bash
#
# install.sh — installs HOSTRIX on a server, in one command:
#
#   curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh | sudo bash
#
# On any VPS, of any provider, whose Linux has systemd and glibc 2.28 or
# more (x86_64 or ARM64): Debian, Ubuntu, AlmaLinux, Rocky Linux, RHEL,
# CentOS Stream, Fedora, Amazon Linux, openSUSE, Arch Linux… and those made
# from them. It installs what HOSTRIX needs (bubblewrap: the sandbox of builds),
# makes the user `hostrix`, installs hostrixd, hostrix-agent and the
# dashboard, the command line (hostrix), the configuration (/etc/hostrix/hostrix.toml, never
# overwritten) and the services hostrixd (its ports held by systemd:
# hostrixd.socket) and hostrix-agent (the firewall, off until asked; the
# updates: hostrix-agent --update), then starts them. Run again, it
# upgrades HOSTRIX and keeps everything else.
#
# Settings, by variables (sudo -E, or before bash: `... | sudo VAR=x bash`):
#   HOSTRIX_EMAIL=you@example.com   also creates the owner account (the
#                                   password is asked, or read from
#                                   HOSTRIX_PASSWORD; without one, a link
#                                   makes it in a browser, on a phone too)
#   HOSTRIX_DOMAIN=hostrix.you.com  publishes the dashboard there, in HTTPS
#                                   (its DNS points to this server; needs
#                                   HOSTRIX_EMAIL, given to Let's Encrypt);
#                                   an address already configured is kept
#   HOSTRIX_DOMAIN=ip               the same without a domain: at the address
#                                   of this server (https://203.0.113.5)
#   HOSTRIX_NAME="Your name"        its name (Owner by default)
#   HOSTRIX_DOCKER=1                also installs Docker, for applications
#                                   in containers and for databases, which a
#                                   new configuration then turns on
#   HOSTRIX_MACHINES=1              also installs what virtual machines need
#                                   (QEMU and passt), and turns them on in a
#                                   new configuration
#   HOSTRIX_FIREWALL=1              turns the firewall on in a new
#                                   configuration (SSH, 80 and 443 only)
#   HOSTRIX_ARCHIVE=/path.tar.gz    installs this archive (made by
#                                   scripts/package.sh) instead of downloading
#   HOSTRIX_MOVE_IN=/dir            brings here the server that
#                                   hostrixd --move-out put in this folder
#                                   (its passphrase is asked, or read from
#                                   HOSTRIX_MOVE_PASSPHRASE)
#   HOSTRIX_JOIN=address/token      makes this machine a node of the HOSTRIX at
#                                   that address, and nothing else: the line
#                                   that its page Nodes gives says it
#   HOSTRIX_URL=https://…           where the release is (its archive, its
#                                   SHA256SUMS, RELEASE and RELEASE.sig)
#   HOSTRIX_KEY=…                   the public key it is signed with, when it
#                                   is a release of yours; empty: not checked
#   HOSTRIX_START=0                 installs without starting the service
#   HOSTRIX_ROOT=/dir               installs under /dir only: no package, no
#                                   user, no service (tests)
set -euo pipefail

# The settings of this script, read once then taken out of the environment:
# hostrixd reads HOSTRIX_<SECTION>__<KEY> as its own configuration, and the
# password must reach no other program.
ROOT="${HOSTRIX_ROOT:-}"
URL="${HOSTRIX_URL:-https://github.com/maxlestage/HOSTRIX/releases/latest/download}"
# The key the releases of HOSTRIX are signed with (docs/en/operations.md).
KEY="${HOSTRIX_KEY-fae65c8fca77dc253d7c2d83e65c216562b593b71a3a7abf481cf9ee580b0f04}"
GIVEN_ARCHIVE="${HOSTRIX_ARCHIVE:-}"
EMAIL="${HOSTRIX_EMAIL:-}"
DOMAIN="${HOSTRIX_DOMAIN:-}"
OWNER_NAME="${HOSTRIX_NAME:-Owner}"
PASSWORD="${HOSTRIX_PASSWORD:-}"
WITH_DOCKER="${HOSTRIX_DOCKER:-0}"
WITH_MACHINES="${HOSTRIX_MACHINES:-0}"
WITH_FIREWALL="${HOSTRIX_FIREWALL:-0}"
START="${HOSTRIX_START:-1}"
# Whether this run made the configuration.
NEW_CONFIG=0
# Whether the owner chooses the password in a browser.
BY_LINK=0
MOVE_IN="${HOSTRIX_MOVE_IN:-}"
MOVE_PASSPHRASE="${HOSTRIX_MOVE_PASSPHRASE:-}"
JOIN="${HOSTRIX_JOIN:-}"
unset HOSTRIX_JOIN HOSTRIX_ROOT HOSTRIX_URL HOSTRIX_KEY HOSTRIX_ARCHIVE HOSTRIX_EMAIL HOSTRIX_NAME HOSTRIX_DOMAIN \
  HOSTRIX_PASSWORD HOSTRIX_DOCKER HOSTRIX_MACHINES HOSTRIX_FIREWALL HOSTRIX_START \
  HOSTRIX_MOVE_IN HOSTRIX_MOVE_PASSPHRASE HOSTRIX_ANY_OS
ARCHIVE=hostrix-linux-$(uname -m)
BIN="$ROOT/usr/local/bin"
SHARE="$ROOT/usr/share/hostrix"
ETC="$ROOT/etc/hostrix"
DATA="$ROOT/var/lib/hostrix"
UNIT="$ROOT/etc/systemd/system/hostrixd.service"
AGENT_UNIT="$ROOT/etc/systemd/system/hostrix-agent.service"
MACHINES_UNIT="$ROOT/etc/systemd/system/hostrix-machines.service"
SOCKET_UNIT="$ROOT/etc/systemd/system/hostrixd.socket"
NODE_UNIT="$ROOT/etc/systemd/system/hostrix-node.service"
NODE_DATA="$ROOT/var/lib/hostrix-node"
CONFIG=/etc/hostrix/hostrix.toml
# The oldest C library the programs of a release start on
# (scripts/build-portable.py).
GLIBC=2.28
# The system: its name, those it is made from.
ID="" LIKE=""

say()  { printf '\033[1;32m[hostrix]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[hostrix]\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[1;31m[hostrix]\033[0m %s\n' "$*" >&2; exit 1; }

# Whether this is a real installation (not under HOSTRIX_ROOT).
real() { [ -z "$ROOT" ]; }

check_system() {
  if real && [ "$(id -u)" -ne 0 ]; then
    die "run it as root: sudo -i, then the same line"
  fi
  case "$(uname -m)" in
    x86_64 | aarch64) ;;
    *) die "HOSTRIX is built for x86_64 and ARM64 only, not $(uname -m)" ;;
  esac
  local pretty=""
  if [ -r /etc/os-release ]; then
    # Read apart: the file sets NAME, VERSION… which must not leak here.
    # shellcheck disable=SC1091
    ID=$(. /etc/os-release && echo "${ID:-}")
    # shellcheck disable=SC1091
    LIKE=$(. /etc/os-release && echo "${ID_LIKE:-}")
    # shellcheck disable=SC1091
    pretty=$(. /etc/os-release && echo "${PRETTY_NAME:-}")
  fi
  if [ -n "$DOMAIN" ]; then
    DOMAIN="${DOMAIN#https://}"
    DOMAIN="${DOMAIN%/}"
    if [ "$DOMAIN" = ip ]; then
      DOMAIN=$(own_address) ||
        die "this server does not know the address everybody reaches it at: your provider shows it; give it, HOSTRIX_DOMAIN=<address>"
    fi
    [[ "$DOMAIN" =~ ^[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?\.[A-Za-z0-9-]+$ ]] ||
      die "HOSTRIX_DOMAIN is a name like hostrix.example.com, not $DOMAIN"
    [[ "$EMAIL" =~ ^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+$ ]] ||
      die "HOSTRIX_DOMAIN needs HOSTRIX_EMAIL: Let's Encrypt asks for an address"
  fi
  real || return 0
  say "system: ${pretty:-$(uname -sr)}"
  # What HOSTRIX cannot do without, whatever the name of the system.
  local glibc
  glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null | awk '{ print $2 }') || true
  [ -n "$glibc" ] ||
    die "HOSTRIX needs the GNU C library, which this system does not have (Alpine and musl): choose another image of your provider, like Debian or Ubuntu"
  [ "$(printf '%s\n' "$GLIBC" "$glibc" | sort -V | head -n 1)" = "$GLIBC" ] ||
    die "this system is too old: glibc $glibc, HOSTRIX needs $GLIBC or more (Debian 10, Ubuntu 20.04, RHEL 8 and after)"
  command -v systemctl >/dev/null 2>&1 || [ "$START" = 0 ] ||
    die "HOSTRIX needs systemd, which this system does not have"
  # A node opens no port.
  [ "$START" = 0 ] || [ -n "$JOIN" ] || check_ports
}

# The ports of the web must be free, or HOSTRIX's already (an upgrade).
check_ports() {
  command -v ss >/dev/null 2>&1 || return 0
  if [ -d /run/systemd/system ] && systemctl is-active --quiet hostrixd.socket; then
    return 0
  fi
  local port who
  for port in 80 443; do
    who=$(ss -Hltnp "sport = :$port" 2>/dev/null | sed -n 's/.*users:(("\([^"]*\)".*/\1/p' | sort -u | paste -sd, -)
    case "$who" in
      "" | hostrixd) ;;
      *) die "port $port is taken by $who: stop it first (systemctl disable --now $who), then run this again" ;;
    esac
  done
}

# How this system installs packages: apt, dnf, yum, zypper or pacman.
manager() {
  local found
  for found in apt-get dnf yum zypper pacman; do
    if command -v "$found" >/dev/null 2>&1; then
      echo "$found"
      return 0
    fi
  done
}

install_with() {
  local with="$1"
  shift
  case "$with" in
    apt-get)
      export DEBIAN_FRONTEND=noninteractive
      apt-get update -qq
      # Nothing that is there goes away for it (another Docker, for one).
      apt-get install -y -qq --no-install-recommends --no-remove "$@" >/dev/null
      ;;
    dnf | yum) "$with" install -y -q "$@" >/dev/null ;;
    zypper) zypper --non-interactive --quiet install --no-recommends "$@" >/dev/null ;;
    # Its lists are not refreshed here: alone, that would mix versions with
    # what is there, and the whole system is not ours to upgrade.
    pacman)
      pacman -S --needed --noconfirm "$@" >/dev/null ||
        die "update this system first (pacman -Syu), then run this again"
      ;;
  esac
}

# Whether this system has the library $1.
has_library() {
  local folder
  for folder in /usr/lib /usr/lib64 /lib /lib64 /usr/lib/*-linux-gnu /lib/*-linux-gnu; do
    [ ! -e "$folder/$1" ] || return 0
  done
  return 1
}

install_packages() {
  real || return 0
  local with packages=() missing=() pair program
  with=$(manager)
  # Only what is missing: some systems have a smaller `curl` of their own,
  # which its package would not replace.
  for pair in curl:curl tar:tar gzip:gzip awk:gawk nft:nftables bwrap:bubblewrap runuser:util-linux openssl:openssl useradd:; do
    program="${pair%%:*}"
    command -v "$program" >/dev/null 2>&1 && continue
    missing+=("$program")
    if [ "$program" = useradd ]; then
      case "$with" in
        apt-get) packages+=(passwd) ;;
        dnf | yum) packages+=(shadow-utils) ;;
        *) packages+=(shadow) ;;
      esac
    else
      packages+=("${pair#*:}")
    fi
  done
  [ -d /etc/ssl/certs ] || packages+=(ca-certificates)
  # Node.js does not start without it, from its version 25.
  if ! has_library libatomic.so.1; then
    case "$with" in
      apt-get | zypper) packages+=(libatomic1) ;;
      dnf | yum) packages+=(libatomic) ;;
      pacman) packages+=(gcc-libs) ;;
    esac
  fi
  # The users systemd makes, one for each application (native_isolation), have
  # a name for the programs that ask: a package of its own on Debian and Ubuntu.
  if [ "$with" = apt-get ] && [ -d /run/systemd/system ] && ! grep -q '^passwd:.*systemd' /etc/nsswitch.conf; then
    packages+=(libnss-systemd)
  fi
  if [ ${#packages[@]} -gt 0 ]; then
    [ -n "$with" ] ||
      die "this system has none of apt, dnf, yum, zypper and pacman: install ${missing[*]}, then run this again"
    say "packages: ${packages[*]}"
    # A mirror being updated may refuse a file for a moment.
    install_with "$with" "${packages[@]}" ||
      { say "$with failed: once more in 30 s" && sleep 30 && install_with "$with" "${packages[@]}"; } ||
      die "$with could not install: ${packages[*]}"
  fi
  if [ "$WITH_DOCKER" = 1 ]; then
    install_docker "$with"
  fi
  if [ "$WITH_MACHINES" = 1 ]; then
    install_qemu "$with"
  fi
}

# What virtual machines need: QEMU for this processor, qemu-img, passt.
install_qemu() {
  local with="$1" names=()
  say "QEMU and passt"
  case "$with:$(uname -m)" in
    apt-get:aarch64) names=(qemu-system-arm qemu-efi-aarch64 qemu-utils passt) ;;
    apt-get:*) names=(qemu-system-x86 qemu-utils passt) ;;
    dnf:* | yum:*) names=(qemu-kvm qemu-img passt) ;;
    zypper:*) names=(qemu qemu-tools passt) ;;
    pacman:*) names=(qemu-base passt) ;;
  esac
  install_with "$with" "${names[@]}" ||
    warn "virtual machines need QEMU and passt, that $with could not install: ${names[*]}"
  [ -e /dev/kvm ] ||
    warn "this server has no /dev/kvm: ask its provider for nested virtualization, or a dedicated server"
}

install_docker() {
  local with="$1"
  if ! command -v docker >/dev/null 2>&1; then
    say "Docker"
    case "$with:$ID:$LIKE" in
      apt-get:*) install_with "$with" docker.io ;;
      zypper:* | pacman:* | dnf:amzn:*) install_with "$with" docker ;;
      dnf:fedora:*) install_with "$with" moby-engine ;;
      dnf:rhel:* | dnf:*rhel* | dnf:*centos* | yum:*)
        # They have podman only: Docker comes from its own packages.
        local from=centos
        [ "$ID" != rhel ] || from=rhel
        curl -fsSL -o /etc/yum.repos.d/docker-ce.repo \
          "https://download.docker.com/linux/$from/docker-ce.repo"
        install_with "$with" docker-ce docker-ce-cli containerd.io
        ;;
      *) die "install Docker by hand on this system (https://docs.docker.com/engine/install/), then run this again" ;;
    esac || die "Docker could not be installed: https://docs.docker.com/engine/install/"
  fi
  if [ -d /run/systemd/system ]; then
    systemctl enable --now docker >/dev/null 2>&1 || warn "Docker does not start: journalctl -u docker"
  fi
  # Its client, that builds the Dockerfiles that ask for BuildKit: packages of
  # its own, whose names change with the system.
  local names
  for names in docker-buildx-plugin "docker-cli docker-buildx" docker-buildx; do
    ! buildkit || return 0
    # shellcheck disable=SC2086
    (install_with "$with" $names) >/dev/null 2>&1 || true
  done
  buildkit ||
    warn "the Dockerfiles that need BuildKit (RUN --mount…) will not be built: install docker-buildx"
}

# Whether the client of Docker knows BuildKit: with a plugin, but the oldest.
buildkit() {
  local version
  ! docker buildx version >/dev/null 2>&1 || return 0
  version=$(docker version --format '{{.Client.Version}}' 2>/dev/null) || true
  [ -n "$version" ] && [ "${version%%.*}" -lt 23 ]
}

# The firewall this system came with lets the web in: HOSTRIX receives it.
open_ports() {
  real && [ "$START" != 0 ] || return 0
  if command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
    firewall-cmd --quiet --permanent --add-service=http --add-service=https
    firewall-cmd --quiet --reload
    say "firewalld: 80 and 443 let in"
  fi
  if command -v ufw >/dev/null 2>&1 && [[ $(LC_ALL=C ufw status 2>/dev/null) == "Status: active"* ]]; then
    ufw allow 80/tcp >/dev/null
    ufw allow 443/tcp >/dev/null
    say "ufw: 80 and 443 let in"
  fi
}

# What guards the system (AppArmor, SELinux) lets HOSTRIX do its work.
let_it_work() {
  real || return 0
  # Ubuntu refuses the namespaces of a sandbox to programs without a
  # profile: hostrixd gets one, that allows them to it and to what it starts.
  local restricted=/proc/sys/kernel/apparmor_restrict_unprivileged_userns
  if [ "$(cat "$restricted" 2>/dev/null)" = 1 ] && [ -f "$1/hostrixd.apparmor" ] &&
    command -v apparmor_parser >/dev/null 2>&1; then
    install -m 0644 "$1/hostrixd.apparmor" /etc/apparmor.d/hostrixd
    if apparmor_parser -r /etc/apparmor.d/hostrixd 2>/dev/null; then
      say "AppArmor: the sandbox of builds allowed to hostrixd"
    else
      warn "AppArmor did not take the profile /etc/apparmor.d/hostrixd: builds may be refused their sandbox"
    fi
  fi
  if command -v restorecon >/dev/null 2>&1; then
    restorecon -RF "$BIN/hostrixd" "$BIN/hostrix-agent" "$SHARE" "$ETC" "$DATA" \
      "$UNIT" "$AGENT_UNIT" "$SOCKET_UNIT" 2>/dev/null || true
  fi
}

# Whether builds get their sandbox, tried as hostrixd does.
check_sandbox() {
  real || return 0
  local said
  said=$(as_hostrix --doctor 2>/dev/null | grep -A 2 "bubblewrap cannot make a sandbox") || return 0
  warn "$said"
}

make_user() {
  real || return 0
  if ! id hostrix >/dev/null 2>&1; then
    say "user hostrix"
    local shell=/bin/false found
    for found in /usr/bin/nologin /sbin/nologin /usr/sbin/nologin; do
      [ ! -x "$found" ] || shell="$found"
    done
    useradd --system --home-dir /var/lib/hostrix --no-create-home \
      --shell "$shell" --user-group hostrix
  fi
  # Virtual machines: the user reaches /dev/kvm.
  if getent group kvm >/dev/null 2>&1; then
    usermod -aG kvm hostrix
  fi
  # Applications in containers: the user reaches the Docker socket.
  if getent group docker >/dev/null 2>&1; then
    usermod -aG docker hostrix
  fi
}

# The archive is one that RELEASE describes, and RELEASE is signed with the key
# of the releases, that whoever takes the place of the server has not.
check_signature() {
  local work="$1" file
  if [ -z "$KEY" ]; then
    warn "HOSTRIX_KEY is empty: the signature of the release is not checked"
    return 0
  fi
  [[ $KEY =~ ^[0-9a-f]{64}$ ]] || die "HOSTRIX_KEY is not 64 hexadecimal digits"
  for file in RELEASE RELEASE.sig; do
    curl -fsSL --retry 3 -o "$work/$file" "$URL/$file" ||
      die "$file cannot be downloaded from $URL: a release that is not signed is not installed"
  done
  { printf 'hostrix release\n'; cat "$work/RELEASE"; } > "$work/message"
  # An Ed25519 public key, and what it signed, as openssl reads them.
  unhex "302a300506032b6570032100$KEY" > "$work/key.der"
  unhex "$(tr -cd '0-9a-f' < "$work/RELEASE.sig")" > "$work/signature"
  if [[ $(openssl pkeyutl -help 2>&1) = *-rawin* ]]; then
    openssl pkeyutl -verify -rawin -pubin -keyform DER -inkey "$work/key.der" \
      -sigfile "$work/signature" -in "$work/message" > /dev/null 2>&1
  else
    # Before OpenSSL 3 it signs and checks no message of this kind.
    verify_with_python "$KEY" "$work/signature" "$work/message"
  fi ||
    die "the release is not signed with the key of HOSTRIX: not installed"
  grep -q "\"archive_sha256\": *\"$(sha256sum "$work/$ARCHIVE.tar.gz" | cut -d' ' -f1)\"" "$work/RELEASE" ||
    die "the archive is not the one the release describes: not installed"
  say "release checked (Ed25519 signature)"
}

# Whether the file $3 has the Ed25519 signature $2 of the key $1, as RFC 8032
# says to check it (section 5.1.7), with nothing but Python.
verify_with_python() {
  local python found
  for found in python3 /usr/libexec/platform-python; do
    ! command -v "$found" > /dev/null 2>&1 || { python="$found" && break; }
  done
  if [ -z "${python:-}" ]; then
    real || die "the signature of the release takes OpenSSL 3 or Python 3 to be checked"
    say "packages: python3 (it checks the signature of the release)"
    install_with "$(manager)" python3 ||
      die "python3 could not be installed, and the openssl of this system is too old to check the signature of the release"
    python=python3
  fi
  "$python" -I - "$@" << 'PYTHON'
import hashlib
import sys

P = 2**255 - 19
L = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, P - 2, P) % P


def add(p, q):
    a = (p[1] - p[0]) * (q[1] - q[0]) % P
    b = (p[1] + p[0]) * (q[1] + q[0]) % P
    c = 2 * p[3] * q[3] * D % P
    d = 2 * p[2] * q[2] % P
    e, f, g, h = b - a, d - c, d + c, b + a
    return e * f % P, g * h % P, f * g % P, e * h % P


def times(n, p):
    q = (0, 1, 1, 0)
    while n:
        if n & 1:
            q = add(q, p)
        p = add(p, p)
        n >>= 1
    return q


def point(data):
    y = int.from_bytes(data, "little")
    sign, y = y >> 255, y & (2**255 - 1)
    square = (y * y - 1) * pow(D * y * y + 1, P - 2, P) % P
    x = pow(square, (P + 3) // 8, P)
    if (x * x - square) % P:
        x = x * pow(2, (P - 1) // 4, P) % P
    if y >= P or (x * x - square) % P or (not x and sign):
        sys.exit("not a point")
    x = P - x if x & 1 != sign else x
    return x, y, 1, x * y % P


key = bytes.fromhex(sys.argv[1])
signature, message = (open(name, "rb").read() for name in sys.argv[2:4])
s = int.from_bytes(signature[32:], "little")
if len(signature) != 64 or s >= L:
    sys.exit("not a signature")
base = point((4 * pow(5, P - 2, P) % P).to_bytes(32, "little"))
said = hashlib.sha512(signature[:32] + key + message).digest()
said = int.from_bytes(said, "little") % L
one, other = times(s, base), add(point(signature[:32]), times(said, point(key)))
same = all((one[i] * other[2] - other[i] * one[2]) % P == 0 for i in (0, 1))
sys.exit(0 if same else "not its signature")
PYTHON
}

# A release signed long ago is not put in the place of a newer one: its
# weaknesses are known.
not_older() {
  local there here
  [ -x "$BIN/hostrixd" ] || return 0
  there=$("$BIN/hostrixd" --version 2>/dev/null | awk '{ print $2 }') || return 0
  here=$("$1" --version | awk '{ print $2 }')
  [[ $there =~ ^[0-9.]+$ && $here =~ ^[0-9.]+$ ]] || return 0
  [ "$(printf '%s\n' "$there" "$here" | sort -V | tail -n 1)" = "$here" ] ||
    die "HOSTRIX $there is installed, and $URL gives $here, older: not installed (HOSTRIX_ARCHIVE installs one you downloaded)"
}

# The bytes that hexadecimal digits say.
unhex() {
  # shellcheck disable=SC2001 # not the same in every bash
  printf '%b' "$(sed 's/../\\x&/g' <<< "$1")"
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
    check_signature "$work"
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
  for program in hostrixd hostrix-agent hostrix; do
    # The command line: not in the archives of 0.1.0.
    [ "$program" != hostrix ] || [ -f "$from/hostrix" ] || continue
    install -m 0755 "$from/$program" "$BIN/$program.new"
    mv -f "$BIN/$program.new" "$BIN/$program"
  done
  swap_dir "$from/dashboard" "$SHARE/dashboard"
  install -m 0644 "$from/hostrix.example.toml" "$SHARE/hostrix.example.toml"
  if [ -f "$ETC/hostrix.toml" ]; then
    say "configuration kept: /etc/hostrix/hostrix.toml"
    # Given its address later: nothing said yet is changed.
    if [ -n "$DOMAIN" ] && ! grep -Eq '^ *(public_url|acme_email) *=' "$ETC/hostrix.toml"; then
      publish_at
    fi
  else
    install -m 0640 "$from/hostrix.example.toml" "$ETC/hostrix.toml"
    NEW_CONFIG=1
    say "configuration made: /etc/hostrix/hostrix.toml"
    if [ "$WITH_FIREWALL" = 1 ]; then
      firewall_on
    fi
    if [ "$WITH_MACHINES" = 1 ]; then
      machines_on
    fi
    if [ "$WITH_DOCKER" = 1 ] || { real && command -v docker >/dev/null 2>&1; }; then
      databases_on
    fi
    if [ -n "$DOMAIN" ]; then
      publish_at
    fi
  fi
  install -m 0644 "$from/hostrixd.service" "$UNIT"
  install -m 0644 "$from/hostrixd.socket" "$SOCKET_UNIT"
  install -m 0644 "$from/hostrix-agent.service" "$AGENT_UNIT"
  # Not in the archives of 0.1.0.
  if [ -f "$from/hostrix-machines.service" ]; then
    install -m 0644 "$from/hostrix-machines.service" "$MACHINES_UNIT"
  fi
  chmod 0750 "$DATA"
  if real; then
    chown root:hostrix "$ETC/hostrix.toml"
    chown hostrix:hostrix "$DATA"
    # What the applications that are services of their own say: written by
    # systemd as root, read by hostrixd.
    install -d -m 0750 -o root -g hostrix /var/log/hostrix-apps
  fi
}

# The address of this server, when it is one that everybody reaches.
own_address() {
  local own
  own=$(ip -4 route get 1.1.1.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p' | head -n 1) || true
  case "$own" in
    "" | 10.* | 127.* | 169.254.* | 192.168.* | 172.1[6-9].* | 172.2[0-9].* | 172.3[01].* | \
      100.6[4-9].* | 100.[7-9][0-9].* | 100.1[01][0-9].* | 100.12[0-7].*) return 1 ;;
  esac
  echo "$own"
}

# Publishes the dashboard at $DOMAIN, in a configuration that says no address.
publish_at() {
  sed -i -e "/^\[api\]/,/^\[/ s|^# public_url = .*|public_url = \"https://$DOMAIN\"|" \
    -e "/^\[proxy\]/,/^\[/ s|^# acme_email = .*|acme_email = \"$EMAIL\"|" "$ETC/hostrix.toml"
  if [[ "$DOMAIN" =~ ^[0-9.]+$ ]]; then
    say "dashboard: https://$DOMAIN"
  else
    say "dashboard: https://$DOMAIN, once its DNS points to this server"
  fi
}

machines_on() {
  sed -i '/^\[compute\]/,/^\[/ s/^enabled *= *false/enabled = true/' "$ETC/hostrix.toml"
}

# Lets this server run databases, in at most half of its memory and of its
# free disk: one is only made when somebody asks for it.
databases_on() {
  local memory disk
  memory=$(awk '$1 == "MemTotal:" { print int($2 / 2048) }' /proc/meminfo)
  disk=$(df -Pm "$DATA" | awk 'NR == 2 { print int($4 / 2) }')
  [ "${memory:-0}" -le 2048 ] || memory=2048
  [ "${disk:-0}" -le 20480 ] || disk=20480
  if [ "${memory:-0}" -lt 384 ] || [ "${disk:-0}" -lt 4096 ]; then
    warn "too little memory or disk for a database: [databases] stays off"
    return 0
  fi
  sed -i -e '/^\[databases\]/,/^\[/ s/^enabled = false/enabled = true/' \
    -e "/^\[databases\]/,/^\[/ s/^memory_mib = .*/memory_mib = $memory/" \
    -e "/^\[databases\]/,/^\[/ s/^disk_mib = .*/disk_mib = $disk/" "$ETC/hostrix.toml"
  say "databases on: $memory MiB of memory and $disk MiB of disk for them all"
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

# Moves the file $1 to $2, for hostrixd to read and nobody else.
put_secret() {
  install -m 0640 "$1" "$2"
  if real; then
    chown root:hostrix "$2"
  fi
  rm -f "$1"
  say "brought too: $2"
}

# Brings here the server put in a folder by hostrixd --move-out, its
# configuration too when this one was just made.
move_in() {
  [ -n "$MOVE_IN" ] || return 0
  [ -d "$MOVE_IN" ] || die "$MOVE_IN is not a folder (HOSTRIX_MOVE_IN)"
  [ ! -e "$DATA/db" ] || die "a server is here already ($DATA/db): nothing is brought over it"
  local passphrase="$MOVE_PASSPHRASE"
  if [ -z "$passphrase" ]; then
    [ -r /dev/tty ] || die "HOSTRIX_MOVE_IN needs HOSTRIX_MOVE_PASSPHRASE when nobody can type it"
    read -r -s -p "Passphrase of the move: " passphrase </dev/tty
    echo
  fi
  say "bringing the server of $MOVE_IN here"
  local copy="$DATA/move-in"
  rm -rf "$copy"
  mkdir -m 0700 "$copy"
  cp -R "$MOVE_IN/." "$copy/"
  if real; then
    chown -R hostrix:hostrix "$copy"
  fi
  local said
  if ! said=$(printf '%s\n' "$passphrase" | as_hostrix --move-in "$copy" 2>&1); then
    rm -rf "$copy"
    die "the server could not be brought here: $said"
  fi
  rm -rf "$copy"
  local restored="$DATA/restored-hostrix.toml" env="$DATA/restored-hostrix.env"
  local key="$DATA/restored-github-app.pem" key_path
  if [ "$NEW_CONFIG" = 1 ] && [ -f "$restored" ]; then
    mv "$ETC/hostrix.toml" "$ETC/hostrix.toml.new-server"
    install -m 0640 "$restored" "$ETC/hostrix.toml"
    if real; then
      chown root:hostrix "$ETC/hostrix.toml"
    fi
    # What the configuration does not go without.
    if [ -f "$env" ] && [ ! -e "$ETC/hostrix.env" ]; then
      put_secret "$env" "$ETC/hostrix.env"
    fi
    key_path=$(awk '/^\[/{ g = /^\[github\]/ } g && /^ *private_key_path *=/{ sub(/^[^"\047]*["\047]/, ""); sub(/["\047].*$/, ""); print; exit }' "$ETC/hostrix.toml")
    if [ -f "$key" ] && [[ "$key_path" == /* ]] && [ ! -e "$ROOT$key_path" ]; then
      mkdir -p "$(dirname "$ROOT$key_path")"
      put_secret "$key" "$ROOT$key_path"
    fi
    # Without a name, it is at the address of this server now.
    local own
    if grep -Eq '^ *public_url *= *"https://[0-9.]+/?"' "$ETC/hostrix.toml"; then
      if own=$(own_address); then
        sed -i -E "s|^ *public_url *= *\"https://[0-9.]+/?\"|public_url = \"https://$own\"|" "$ETC/hostrix.toml"
        say "dashboard: https://$own, no longer at the address of the old server"
      else
        warn "public_url, in /etc/hostrix/hostrix.toml, is the address of the old server: put that of this one"
      fi
    fi
    if grep -Eq '^ *server_addresses *= *\[ *"' "$ETC/hostrix.toml"; then
      warn "server_addresses, in /etc/hostrix/hostrix.toml, still says the addresses of the old server: put those of this one"
    fi
    check_config
  fi
  say "server brought here: point the DNS of your domains to this server"
}

make_owner() {
  [ -n "$EMAIL" ] || return 0
  local password="$PASSWORD"
  if [ -z "$password" ]; then
    # Nobody to type it, or a phone where it is easier in the browser.
    if { : </dev/tty; } 2>/dev/null; then
      read -r -s -p "Password of $EMAIL (12 characters or more; none: a link to choose it in a browser): " password </dev/tty || true
      echo
    fi
    if [ -z "$password" ]; then
      BY_LINK=1
      return 0
    fi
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
  # Started, never restarted: that would shut the virtual machines down.
  if [ -f "$MACHINES_UNIT" ]; then
    systemctl enable --now hostrix-machines >/dev/null 2>&1 ||
      warn "hostrix-machines does not start: journalctl -u hostrix-machines"
  fi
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
      systemctl is-active --quiet hostrix-agent ||
        die "hostrix-agent does not start: journalctl -u hostrix-agent"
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

dashboard_at() {
  local url
  url=$(awk -F'"' '/^\[/{ a = /^\[api\]/ } a && /^ *public_url *=/{ print $2; exit }' "$ETC/hostrix.toml")
  if [ -n "$url" ]; then
    echo "$url"
  else
    echo "from your computer: ssh -L 7070:127.0.0.1:7070 <server>, then http://localhost:7070"
    echo "                 from a phone: this again, with HOSTRIX_DOMAIN=ip and HOSTRIX_EMAIL=you@example.com"
  fi
}

# Makes this machine a node, with what is in the folder $1.
join_as_node() {
  local from="$1" address="${JOIN%%/*}" token="${JOIN#*/}" answer
  [[ "$address" =~ ^[A-Za-z0-9][A-Za-z0-9.-]*(:[0-9]+)?$ && "$token" =~ ^[A-Za-z0-9_-]+$ ]] ||
    die "HOSTRIX_JOIN is not what the page Nodes gives: copy the whole line"
  if real && [ -d /run/systemd/system ]; then
    ! systemctl is-active --quiet hostrixd ||
      die "HOSTRIX itself runs on this machine: it does already what a node would"
    ! systemctl is-active --quiet hostrix-node ||
      die "this machine is a node already: revoke it in the page Nodes first, then systemctl stop hostrix-node here"
  fi
  [ -x "$from/hostrix-node" ] || die "this release has no hostrix-node"
  mkdir -p "$BIN" "$ETC" "$NODE_DATA" "$(dirname "$NODE_UNIT")"
  install -m 0755 "$from/hostrix-node" "$BIN/hostrix-node.new"
  mv -f "$BIN/hostrix-node.new" "$BIN/hostrix-node"
  install -m 0644 "$from/hostrix-node.service" "$NODE_UNIT"
  chmod 0750 "$ETC" "$NODE_DATA"
  if real; then
    chown root:hostrix "$ETC"
    chown hostrix:hostrix "$NODE_DATA"
    ! command -v restorecon >/dev/null 2>&1 ||
      restorecon -RF "$BIN/hostrix-node" "$ETC" "$NODE_DATA" "$NODE_UNIT" 2>/dev/null || true
  fi
  # Last: the line works once. The token is on no command line.
  say "joining $address"
  answer=$(mktemp "$ETC/node.XXXXXX")
  local code
  code=$(printf '{"token":"%s","arch":"%s"}' "$token" "$(uname -m)" |
    curl -sS -o "$answer" -w '%{http_code}' -H 'content-type: application/json' --data @- \
      "https://$address/v1/nodes/join") || { rm -f "$answer" && die "$address does not answer"; }
  if [ "$code" != 201 ]; then
    local why
    why=$(sed -n 's/.*"detail":"\([^"]*\)".*/\1/p' "$answer" | head -n 1)
    rm -f "$answer"
    die "$address refused: ${why:-it answered $code}"
  fi
  chmod 0640 "$answer"
  if real; then
    chown root:hostrix "$answer"
  fi
  mv -f "$answer" "$ETC/node.json"
  # The port of the web, unless the line says another.
  [[ "$address" == *:* ]] || address="$address:443"
  printf 'HOSTRIX_NODE_ENROLLMENT=/etc/hostrix/node.json\nHOSTRIX_NODE_CONTROL=%s\n' "$address" > "$ETC/node.env"
  # Asked to hold copies of the databases: half of the machine is theirs.
  if [ "$WITH_DOCKER" = 1 ]; then
    printf 'HOSTRIX_NODE_DATABASES=cpus=%s,memory-mib=%s,disk-mib=%s\n' "$(nproc)" \
      "$(awk '/^MemTotal:/ { print int($2 / 2048) }' /proc/meminfo)" \
      "$(df -Pm "$NODE_DATA" | awk 'NR == 2 { print int($4 / 2) }')" >> "$ETC/node.env"
  fi
  chmod 0644 "$ETC/node.env"
  if real && [ "$START" != 0 ] && [ -d /run/systemd/system ]; then
    systemctl daemon-reload
    systemctl enable hostrix-node >/dev/null 2>&1
    systemctl restart hostrix-node
    sleep 3
    systemctl is-active --quiet hostrix-node ||
      die "hostrix-node does not start: journalctl -u hostrix-node"
  else
    say "service installed, not started"
  fi
  cat <<EOF

This machine is a node of https://${address%:443}: its page Nodes shows it.
  journal        journalctl -u hostrix-node -f
EOF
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
  "$work/$ARCHIVE/hostrixd" --version >/dev/null 2>&1 ||
    die "the programs of this release do not start on this system: $("$work/$ARCHIVE/hostrixd" --version 2>&1 | head -n 1)"
  if [ -n "$JOIN" ]; then
    join_as_node "$work/$ARCHIVE"
    return 0
  fi
  [ -n "$GIVEN_ARCHIVE" ] || not_older "$work/$ARCHIVE/hostrixd"
  install_files "$work/$ARCHIVE"
  let_it_work "$work/$ARCHIVE"
  check_config
  check_sandbox
  # Before the service starts: the database is free.
  if real && [ -d /run/systemd/system ] && systemctl is-active --quiet hostrixd; then
    [ -z "$EMAIL" ] || systemctl stop hostrixd
  fi
  move_in
  make_owner
  open_ports
  start_service
  cat <<EOF

HOSTRIX is installed.
  configuration  /etc/hostrix/hostrix.toml   (then: systemctl reload hostrixd)
  data           /var/lib/hostrix
  journal        journalctl -u hostrixd -f
  firewall       $(firewall_state)
  dashboard      $(dashboard_at)
EOF
  # A server that had its configuration has its account.
  local link=""
  if [ "$BY_LINK" = 1 ] || { [ -z "$EMAIL" ] && [ -z "$MOVE_IN" ] && [ "$NEW_CONFIG" = 1 ]; }; then
    link=$(as_hostrix --setup-link) || warn "no link for the first account: ask again with hostrixd --setup-link"
  fi
  if [ -n "$link" ]; then
    cat <<EOF

Make the first account, that owns everything here, by opening this link (once,
within a day; keep it for yourself):

  $link

EOF
  fi
}

main "$@"
