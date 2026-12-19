#!/usr/bin/env bash
#
# install-ovh-vps.sh — Provision a fresh OVH VPS for Hostrix.
#
# Installs the host prerequisites needed to build and run the Hostrix
# workspace: system packages, the Rust toolchain, and container/networking
# tooling. Safe to re-run (idempotent where possible).
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/hostrix/hostrix/main/scripts/install-ovh-vps.sh \
#     | sudo bash
#
# Environment overrides:
#   HOSTRIX_VERSION   Rust toolchain channel (default: stable)
#   SKIP_CONTAINER    Set to "1" to skip Docker/containerd installation
#
set -euo pipefail

log()  { printf '\033[1;32m[hostrix]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[hostrix]\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[1;31m[hostrix:error]\033[0m %s\n' "$*" >&2; exit 1; }

need_root() {
  [ "$(id -u)" -eq 0 ] || die "this script must be run as root (use sudo)"
}

detect_os() {
  local id=""
  if [ -r /etc/os-release ]; then
    # shellcheck disable=SC1091
    . /etc/os-release
    id="${ID:-unknown}"
  fi
  case "$id" in
    debian|ubuntu) echo "debian" ;;
    centos|rhel|almalinux|rocky) echo "rhel" ;;
    *) warn "unknown OS '$id'; attempting debian-style install" ; echo "debian" ;;
  esac
}

install_debian() {
  log "installing base packages (debian family)"
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -y
  apt-get install -y --no-install-recommends \
    ca-certificates curl git unzip tar \
    build-essential pkg-config \
    iptables nftables

  log "installing git, curl, and build tooling"
}

install_rhel() {
  log "installing base packages (rhel family)"
  dnf install -y \
    ca-certificates curl git unzip tar \
    gcc gcc-c++ make pkgconfig \
    iptables nftables || {
    log "dnf unavailable, falling back to yum"
    yum install -y \
      ca-certificates curl git unzip tar \
      gcc gcc-c++ make pkgconfig \
      iptables nftables
  }
}

install_rust() {
  local channel="${HOSTRIX_VERSION:-stable}"
  if command -v rustc >/dev/null 2>&1; then
    log "rustc already present: $(rustc --version)"
    return 0
  fi
  log "installing Rust toolchain ($channel) via rustup"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --default-toolchain "$channel" --profile minimal
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
  log "rust installed: $(rustc --version)"
}

install_containers() {
  if [ "${SKIP_CONTAINER:-0}" = "1" ]; then
    log "SKIP_CONTAINER=1, skipping container tooling"
    return 0
  fi
  log "installing container tooling (docker + containerd)"
  if command -v docker >/dev/null 2>&1; then
    log "docker already present: $(docker --version 2>/dev/null || true)"
    return 0
  fi
  install -m 0755 -d /etc/apt/sources.list.d
  curl -fsSL https://download.docker.com/linux/$(. /etc/os-release; echo "$ID")/gpg \
    -o /etc/apt/keyrings/docker.asc 2>/dev/null \
    || { warn "could not fetch docker key; skipping container install"; return 0; }
  echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] \
    https://download.docker.com/linux/$(. /etc/os-release; echo "$ID") stable main" \
    > /etc/apt/sources.list.d/docker.list
  apt-get update -y
  apt-get install -y --no-install-recommends docker-ce docker-ce-cli containerd.io
  systemctl enable --now docker || warn "could not enable docker service"
}

apply_firewall_defaults() {
  log "applying default firewall allow-list for Hostrix services"
  # Allow common Hostrix service ports. Override as needed.
  if command -v ufw >/dev/null 2>&1; then
    ufw allow 22/tcp     >/dev/null 2>&1 || true
    ufw allow 80/tcp     >/dev/null 2>&1 || true
    ufw allow 443/tcp    >/dev/null 2>&1 || true
    ufw allow 8080/tcp   >/dev/null 2>&1 || true  # hostrixd API
    ufw allow 8443/tcp   >/dev/null 2>&1 || true
  else
    warn "ufw not found; skipping firewall defaults"
  fi
}

main() {
  need_root
  log "provisioning Hostrix host on $(detect_os)"
  case "$(detect_os)" in
    debian) install_debian ;;
    rhel)   install_rhel ;;
  esac

  install_rust
  install_containers
  apply_firewall_defaults

  log "done. Next steps:"
  cat <<'NEXT'
    1. Clone the Hostrix workspace:
         git clone https://github.com/hostrix/hostrix.git
    2. Build the workspace:
         cargo build --workspace --release
    3. Start the daemon:
         ./target/release/hostrixd --bind 0.0.0.0:8080
NEXT
}

main "$@"
