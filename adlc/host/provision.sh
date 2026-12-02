#!/usr/bin/env bash
# ADLC agent host provisioning (spec 0025).
#
# SCAFFOLD: this script has NEVER been run on a real machine. It has only been syntax-checked
# (`bash -n`). Tailscale's auth-key handling and the sshd settings are unverified assumptions. Read
# it, and try it on a disposable VM first. Herdr (spec 0028): the installer URL exists and, read on
# 2026-12-02, was a 150-line script that fetches https://herdr.dev/latest.json, downloads the
# linux binary named there, checks the SHA-256 listed there, and installs it to ~/.local/bin/herdr.
# The script was read, not run. The installer hash below pins the installer, not the binary: the
# manifest it reads is mutable and always names the latest release.
#
# Idempotent. For a fresh Debian or Ubuntu machine. Run as root.
#
# Environment variables (nothing else is read):
#   TS_AUTHKEY             required unless the host is already on the tailnet. A single-use, tagged Tailscale auth key. Read once, passed
#                          to `tailscale up`, then unset. It is never written to disk or echoed.
#                          Known limit: it is briefly visible in the argv of `tailscale up`.
#   REPO_URL               required. Git URL of this repository. Authentication is whatever the
#                          host has (a deploy key for work/* and the claims ref; see README.md).
#   HERDR_INSTALL_SHA256   required. Expected SHA-256 of the Herdr installer. The installer is
#                          downloaded to a file, its hash printed, and it is run only on a match.
#   ADLC_USER              optional, default "agent". The unprivileged user that runs everything.
#   HERDR_INSTALL_URL      optional. Default https://herdr.dev/install.sh (exists; read, not run).
#
# It does not install or log in to any agent harness: that is the admin's interactive step.
set -euo pipefail

ADLC_USER="${ADLC_USER:-agent}"
HERDR_INSTALL_URL="${HERDR_INSTALL_URL:-https://herdr.dev/install.sh}"
REPO_URL="${REPO_URL:-}"
HERDR_INSTALL_SHA256="${HERDR_INSTALL_SHA256:-}"
HOME_DIR="/home/${ADLC_USER}"
REPO_DIR="${HOME_DIR}/work/repo"

log() { printf 'provision: %s\n' "$*"; }
die() { printf 'provision: error: %s\n' "$*" >&2; exit 1; }

preflight() {
  [ "$(id -u)" -eq 0 ] || die "run as root"
  [ -r /etc/os-release ] || die "cannot read /etc/os-release"
  # shellcheck disable=SC1091
  . /etc/os-release
  case "${ID:-}" in debian | ubuntu) ;; *) die "only Debian and Ubuntu are supported (found ${ID:-unknown})" ;; esac
  case "$ADLC_USER" in *[!a-z0-9_-]* | "") die "ADLC_USER must be lowercase letters, digits, - or _" ;; esac
  if ! { command -v tailscale >/dev/null 2>&1 && tailscale ip -4 >/dev/null 2>&1; }; then
    [ -n "${TS_AUTHKEY:-}" ] || die "TS_AUTHKEY is required (a single-use tagged Tailscale auth key)"
  fi
  [ -n "$REPO_URL" ] || die "REPO_URL is required"
  [ -n "$HERDR_INSTALL_SHA256" ] || die "HERDR_INSTALL_SHA256 is required: download the installer, read it, and pass its SHA-256"
}

install_packages() {
  log "installing build essentials, git, Python 3, OpenSSH"
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq build-essential pkg-config libssl-dev git python3 curl ca-certificates openssh-server sudo
}

create_user() {
  if id "$ADLC_USER" >/dev/null 2>&1; then
    log "user ${ADLC_USER} exists"
  else
    log "creating user ${ADLC_USER}"
    adduser --disabled-password --gecos "ADLC agent" "$ADLC_USER" >/dev/null
  fi
  install -d -o "$ADLC_USER" -g "$ADLC_USER" -m 0755 "${HOME_DIR}/work"
}

install_rust() {
  if sudo -u "$ADLC_USER" -H bash -lc 'command -v rustup' >/dev/null 2>&1; then
    log "rustup already installed for ${ADLC_USER}"
  else
    log "installing the Rust toolchain for ${ADLC_USER} (stable, rustfmt, clippy)"
    local tmp; tmp="$(mktemp -d)"
    curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs -o "${tmp}/rustup-init.sh"
    log "rustup installer sha256: $(sha256sum "${tmp}/rustup-init.sh" | cut -d' ' -f1)"
    chmod 0755 "$tmp"; chmod 0644 "${tmp}/rustup-init.sh"
    sudo -u "$ADLC_USER" -H sh "${tmp}/rustup-init.sh" -y --profile minimal --default-toolchain stable
    rm -rf "$tmp"
  fi
  sudo -u "$ADLC_USER" -H bash -lc 'rustup default stable && rustup component add rustfmt clippy'
}

install_tailscale() {
  if command -v tailscale >/dev/null 2>&1; then
    log "tailscale already installed"
  else
    log "installing Tailscale"
    local tmp; tmp="$(mktemp -d)"
    curl --proto '=https' --tlsv1.2 -fsSL https://tailscale.com/install.sh -o "${tmp}/tailscale-install.sh"
    log "tailscale installer sha256: $(sha256sum "${tmp}/tailscale-install.sh" | cut -d' ' -f1)"
    sh "${tmp}/tailscale-install.sh"
    rm -rf "$tmp"
  fi
  systemctl enable --now tailscaled
}

join_tailnet() {
  local id host
  id="$( (cat /etc/machine-id 2>/dev/null || hostname) | tr -dc 'a-f0-9' | cut -c1-6)"
  host="agent-${id:-000000}"
  if tailscale ip -4 >/dev/null 2>&1; then
    log "already on the tailnet as $(tailscale status --self --json 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin)["Self"]["HostName"])' 2>/dev/null || echo "$host")"
  else
    log "joining the tailnet as ${host} (Tailscale SSH off: plain OpenSSH on the tailnet interface)"
    tailscale up --auth-key="$TS_AUTHKEY" --hostname="$host" --ssh=false
  fi
  unset TS_AUTHKEY || true
}

harden_sshd() {
  local ts_ip keys="${HOME_DIR}/.ssh/authorized_keys"
  ts_ip="$(tailscale ip -4 2>/dev/null | head -n1 || true)"
  [ -n "$ts_ip" ] || die "no tailnet IPv4 address; refusing to restrict sshd"
  if [ ! -s "$keys" ]; then
    if [ -s /root/.ssh/authorized_keys ]; then
      log "copying root's authorized_keys to ${ADLC_USER} so the admin can still log in"
      install -d -o "$ADLC_USER" -g "$ADLC_USER" -m 0700 "${HOME_DIR}/.ssh"
      install -o "$ADLC_USER" -g "$ADLC_USER" -m 0600 /root/.ssh/authorized_keys "$keys"
    else
      log "WARNING: ${ADLC_USER} has no authorized_keys; NOT changing sshd (it would lock you out)."
      log "         Add the admin's public key to ${keys}, then re-run this script."
      return 0
    fi
  fi
  install -d -m 0755 /etc/ssh/sshd_config.d
  cat >/etc/ssh/sshd_config.d/10-adlc.conf <<CONF
# managed by adlc/host/provision.sh
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin prohibit-password
ListenAddress 127.0.0.1
ListenAddress ${ts_ip}
CONF
  # sshd must start after tailscaled so the tailnet address exists when it binds.
  install -d -m 0755 /etc/systemd/system/ssh.service.d
  printf '[Unit]\nAfter=tailscaled.service\nWants=tailscaled.service\n' >/etc/systemd/system/ssh.service.d/adlc.conf
  sshd -t || die "sshd configuration test failed; leaving it for you to inspect"
  systemctl daemon-reload
  # Newer Ubuntu starts sshd through ssh.socket, which ignores ListenAddress: use the service.
  if systemctl is-active --quiet ssh.socket 2>/dev/null; then
    systemctl disable --now ssh.socket
    systemctl enable --now ssh.service
  fi
  systemctl restart ssh 2>/dev/null || systemctl restart sshd
  log "sshd now listens on 127.0.0.1 and ${ts_ip} only, password login off"
}

install_herdr() {
  if sudo -u "$ADLC_USER" -H bash -lc 'command -v herdr' >/dev/null 2>&1; then
    log "herdr already installed for ${ADLC_USER}"
    return 0
  fi
  local tmp actual; tmp="$(mktemp -d)"
  curl --proto '=https' --tlsv1.2 -fsSL "$HERDR_INSTALL_URL" -o "${tmp}/herdr-install.sh"
  actual="$(sha256sum "${tmp}/herdr-install.sh" | cut -d' ' -f1)"
  log "herdr installer sha256: ${actual}"
  if [ "$actual" != "$HERDR_INSTALL_SHA256" ]; then
    rm -rf "$tmp"
    die "Herdr installer hash does not match HERDR_INSTALL_SHA256; refusing to run it"
  fi
  chmod 0755 "$tmp"; chmod 0644 "${tmp}/herdr-install.sh"
  sudo -u "$ADLC_USER" -H sh "${tmp}/herdr-install.sh"
  rm -rf "$tmp"
}

clone_repo() {
  if [ -d "${REPO_DIR}/.git" ]; then
    log "repository already cloned at ${REPO_DIR}"
  else
    log "cloning the repository into ${REPO_DIR}"
    sudo -u "$ADLC_USER" -H git clone "$REPO_URL" "$REPO_DIR"
  fi
}

install_unit() {
  local src="${REPO_DIR}/adlc/host/adlc-runner.service"
  [ -r "$src" ] || die "${src} not found in the clone"
  sed "s/@ADLC_USER@/${ADLC_USER}/g" "$src" >/etc/systemd/system/adlc-runner.service
  systemctl daemon-reload
  log "installed adlc-runner.service (NOT enabled)"
  src="${REPO_DIR}/adlc/host/adlc-herdr.service"
  [ -r "$src" ] || die "${src} not found in the clone"
  sed "s/@ADLC_USER@/${ADLC_USER}/g" "$src" >/etc/systemd/system/adlc-herdr.service
  systemctl daemon-reload
  log "installed adlc-herdr.service (NOT enabled; adlc-runner requires it)"
}

next_steps() {
  cat <<MSG

provision: done. Remaining manual steps (see adlc/host/README.md):
  1. ssh to this host over the tailnet as ${ADLC_USER} and log in to each agent harness
     interactively (for example run 'claude' and complete the login). Logins stay on this host.
  2. Add this host in the Herdr app (herdr machine add <tailnet name>), and check it can attach
     (not verified: it needs a Herdr server on this host and plain SSH to it; see README.md).
  3. Optionally write ~/.config/adlc/host.toml (profiles, max_parallel) as ${ADLC_USER}.
  4. Try 'scripts/adlc-runner --dry-run' in ${REPO_DIR}, then:
       systemctl enable --now adlc-herdr adlc-runner   # the runner requires the Herdr server
MSG
}

main() {
  preflight
  install_packages
  create_user
  install_rust
  install_tailscale
  join_tailnet
  harden_sshd
  install_herdr
  clone_repo
  install_unit
  next_steps
}

main "$@"
