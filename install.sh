#!/usr/bin/env bash
# Installs Ragon from a release, with no checkout of the repository and nothing compiled.
#
#   ./install.sh [--role client|node] [--version X.Y.Z] [--no-advertise]
#                [--from <dir>] [--host-setup | --no-host-setup] [--no-model] [--no-app] [--dry-run]
#   ./install.sh --role node --undo-remote-login  # Mac only, from a local terminal
#
# What it installs depends on the machine:
#
#   client   the `ragon` terminal agent and its commands (`ragon-search`, `ragon-fetch`,
#            `ragon-code` and, on Linux, `ragon-docs` when the release carries them): prebuilt
#            binaries, downloaded from the release, checked against its checksum file, placed in
#            ~/.local/share/dreamference/ragon/bin and linked into ~/.local/bin. Releases carry it
#            for arm64 and x86-64 Linux and for macOS (Apple silicon and Intel). On a Mac it also
#            installs the desktop app, Ragon.app, from the release's dmg for that Mac (checked
#            against SHA256SUMS like everything else), into /Applications when you can write
#            there and ~/Applications otherwise; --no-app leaves it out. Downloaded with curl, it
#            carries no quarantine mark, so the unsigned preview opens with no Gatekeeper dialog.
#   node     the client, plus `ragon-admin` (the Python package, from the release's wheel, in a
#            virtualenv of its own) and everything else a node needs, with no question asked:
#            python3-venv where the system lacks it; the host settings a model load needs, and
#            Wi-Fi power saving off, which loses the mDNS clients find a node by (`ragon-admin
#            host setup --yes`); you in the `docker` group; lingering, so jobs and
#            Night Shift tasks outlive a logout; the node offered to the local network
#            (`ragon-admin node enable --yes`), so `ragon` on your other computers finds it with no
#            address typed; what the local file index loads (`ragon-admin docs setup`, about
#            320 MB); and the default model, downloaded and served (`ragon-admin model
#            download`, `ragon-admin server start`, logged to ~/.local/state/dreamference/
#            install-<time>.log). It ends with a summary of every step, done or failed. This is
#            what a GB10 (DGX Spark and its siblings) gets by default, and so does an AMD Strix
#            Halo (Ryzen AI Max, x86-64 Ubuntu; PCI 1002:1586, KFD gfx1151) whose kernel and GPU
#            memory pass the checks it prints, but there the NVIDIA steps are left out, the model
#            server is not installed until its image is pinned, and it asks for /dev/kfd,
#            /dev/dri/renderD* and the groups video and render. Every other machine gets the client.
#
# A Mac as a node (specs/DREAMFERENCE_MAC_NODE.md §6; its gate G1 passed on 2026-12-13): `--role node`
# installs it, and `--role node --dry-run` runs its checks and prints every step, changing nothing and asking for no password. The checks come first and every
# refusal ends "Nothing was installed.": Apple silicon (M5: full speed; M2, M3 and M4
# with at least 48 GB use older mode; less memory is refused; M1
# is refused), macOS 27.2 or later (the engine's release floor), memory by the Metal
# recipes (36 GB and more as they are, 48 GB with the fit check's little-room warning, less than
# 36 GB with the recipes' warning; the install goes on), the
# Command Line Tools. FileVault, Remote Login, the GPU working-set cap, the power source and
# cable or Wi-Fi are reported. Then, with one sudo named up front: the engine tarball (checked
# against SHA256SUMS) unpacked root-owned under /usr/local/lib/ragon, the hidden role account
# _ragon, /Library/Application Support/Ragon, `ragon server install` (the LaunchDaemon
# ai.dreamference.ragon-node) and the model (the NVFP4 snapshot, the DFlash2 drafter and its
# sparse head, resumable, the free space checked first) into <state dir>/model and /drafter.
# At the end `ragon server setup` says which of the Mac's settings the node needs changed (power) and
# asks once. With nobody to ask nothing is changed, unless --host-setup is the yes; --no-host-setup
# leaves the step out.
#
# You can run it on a fresh GB10 and leave. A node install changes the machine outside your home
# folder, so it needs root, asked for once after the fit check: nothing at all when sudo needs no
# password (root, or a NOPASSWD rule), otherwise sudo's own password prompt, after which sudo is
# kept from expiring until the script ends. With no terminal to ask on (`curl … | bash` over a
# plain ssh) and a sudo that wants a password, it stops before downloading install payloads and says how
# to run it so that it can ask: download it, then `bash install.sh` in a terminal (or `ssh -t`).
#
# System updates. A node also checks, at the start, for package upgrades (`apt-get update`;
# NVIDIA's DGX, CUDA and driver packages are named) and firmware (`fwupdmgr`). At a terminal it
# asks, default no: install them now? Yes installs them after
# everything else (`apt-get full-upgrade`, firmware staged for the next boot); it never reboots,
# and the summary says when to. With no terminal they are only listed, with the commands.
#
# A client has no ragon-admin: `ragon node list`, `ragon login --primary <address>` and `ragon exec` are its tools; ripgrep
# is recommended (`ragon doctor` warns without it). The release key is embedded below, not a release asset.
#
# The desktop app comes with the client on every platform, a node with no screen included;
# --no-app leaves it out. On Linux it is the release's .deb unpacked for this user (no password; the
# AppArmor profile of Ubuntu 24.04+ is the one step that needs root), `ragon-app` linked beside `ragon`.
#
# First machine, or one more. A new Linux node asks one question at a terminal (specs/
# DREAMFERENCE_FRONTDOOR.md R2): "First machine", the default, is everything above; "Add to my cluster"
# opens no door and downloads no model: it lists the primaries on the network, asks the chosen one for
# pairing (`ragon-admin node request`), and the primary sends its model once an admin approves. Pairing
# by request is on unless `node_pairing_v2 = false` is in config.toml, here or on the primary. With no
# terminal it is a first machine, and a machine that Ragon already set up is never asked again. An install that was
# stopped after "Add to my cluster" goes on with it when it is run again.
#
# --no-advertise keeps the node off the local network (`ragon-admin node enable` offers it later).
#
# It downloads the same assets, by the same names and with the same checks, as `ragon update`
# (ragon-rs/src/update.rs), so a machine installed this way is updated by that command, the Mac's
# desktop app included: the script records where it put the app ($RAGON_INSTALL_DIR/
# desktop-app), and `ragon update` updates an app it finds recorded, under the same checks.
#
# The repository is public, so no token is needed. One is used when present (GH_TOKEN,
# GITHUB_TOKEN, or a logged-in `gh`): it raises GitHub's rate limit, and it is what reads a private
# fork named by RAGON_RELEASE_REPO.
# RAGON_RELEASE_REPO names another repository (a fork), RAGON_RELEASE_API another API root (the
# tests' stand-in server); RAGON_INSTALL_DIR and RAGON_VENV move the two directories, and
# RAGON_APP_DIR the folder the Mac's app goes into. RAGON_VENV names a folder that is new, empty or
# the virtualenv of an earlier install; anything else is refused and left as it is.
#
# Releases from 0.9.0 on are signed: SHA256SUMS, which lists every file of the release, carries an
# Ed25519 signature by Ragon's release key (SHA256SUMS.sig), checked here with OpenSSH's
# `ssh-keygen -Y verify` (OpenSSH 8.1 or newer, which Linux distributions and macOS ship) against
# the key below. Nothing is installed from a signed release whose signature does not verify, or
# from a release from 0.9.0 on that is unsigned. specs/DREAMFERENCE_RELEASE_SIGNING.md.
#
# --from <dir> installs from a directory holding the same asset names and the same checksum and
# signature files instead of a GitHub release, with no network for Ragon's own files
# (`ragon-admin node provision` copies such a bundle from another node; specs/
# DREAMFERENCE_RAGON_FLEET.md §7.2). The checks are the same. A `VERSION` file in it names the
# version, and a `wheelhouse/` folder in it, if present, holds the Python dependencies so pip needs
# no index either. --no-host-setup and --no-model are for provisioning, which does those parts
# itself: the root half with `sudo ragon-admin node prepare` (host settings, Wi-Fi power saving,
# docker group, lingering), and the model copied from the machine provisioning it. With --no-host-setup this
# script needs no root, and checks for no system updates.
#
# The first step is the fit check. The installer reads the release's signed SHA256SUMS and checks
# the fit.sh it names before running it. A checkout bundle's installer pins its own fit.sh.
# --role node stops on client-only or an unusable check
# before host preparation or payload downloads. A disk shortfall stops a node's model download
# (--no-model only warns).
#
# RAGON_JOINS_CLUSTER=1 (`ragon-admin node push` sets it): this machine is being added to a cluster, so
# another machine having the cluster's name is as it should be.
#
# RAGON_LINGER_DIR, RAGON_PCI_DEVICES and the PATH are where the tests point it at
# stand-ins; nothing else reads them.
#
# For a development install from a checkout, use scripts/install_gb10.sh instead.
set -euo pipefail

ragon_install() {
local -a installer_args=("$@")

# The release keys, the lines of ragon-rs/release-signing.pub (a test keeps them equal).
RELEASE_KEYS='ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAII9boVZe01adX9jSk8Hh/GAJURmqzCznictI3meZX0/i ragon-release-2026-11'
SIGNED_SINCE="0.9.0"
# FleetBundle fills this only in the installer it builds and copies over SSH.
CHECKOUT_FIT_SHA256=""

PUBLIC_REPO="dreamference/ragon"
PUBLIC_ORIGIN="https://github.com"
REPO="${RAGON_RELEASE_REPO:-$PUBLIC_REPO}"
API="${RAGON_RELEASE_API:-https://api.github.com}"
INSTALL_DIR="${RAGON_INSTALL_DIR:-$HOME/.local/share/dreamference/ragon}"
VENV_DIR="${RAGON_VENV:-$HOME/.local/share/dreamference/venv}"
LINK_DIR="$HOME/.local/bin"
ROLE=""
VERSION=""
ADVERTISE=1
FROM=""
HOST_SETUP=1
HOST_SETUP_YES=0
MODEL=1
APP=1
APP_PROBE_FAILED=0
DRY_RUN=0
UNDO_REMOTE_LOGIN=0
APP_DIR="${RAGON_APP_DIR:-}"
INSTALL_ARGS=("$@")

# A line that cannot be written (a reader that went away) is dropped, never the end of the run.
say()  { printf '%s\n' "$*" 2>/dev/null || true; }
fail() { printf '❌ %s\n' "$*" >&2 2>/dev/null || true; exit 1; }

# The comment block at the top, without its `# `. Read from standard input (`curl … | bash -s --
# --help`) the script is no file, so there is no header to read: it says where to find one.
usage() {
    if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "${BASH_SOURCE[0]}" ]; then
        awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "${BASH_SOURCE[0]}"
    else
        say "The help is the comment at the top of install.sh: download it (curl -fsSLO <the URL you piped>), then: bash install.sh --help"
    fi
}

# What the summary lists: `step done|failed|off|available|todo|deferred <text>`. A step is done or failed; `off`
# is only ever an opt-out given on the command line, `available` only the system updates, `todo` a
# setting the user makes by hand: the install itself is complete, so the exit status stays 0.
STEPS=()
step() { STEPS+=("$1|$2"); }

LOG_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/dreamference"
LOG="$LOG_DIR/install-$(date +%Y%m%d-%H%M%S).log"
LINGER_DIR="${RAGON_LINGER_DIR:-/var/lib/systemd/linger}"

while [ $# -gt 0 ]; do
    case "$1" in
        --role)      [ $# -ge 2 ] || fail "--role needs a value (see --help)"; ROLE="$2"; shift 2 ;;
        --role=*)    ROLE="${1#*=}"; shift ;;
        --version)   [ $# -ge 2 ] || fail "--version needs a value (see --help)"; VERSION="$2"; shift 2 ;;
        --version=*) VERSION="${1#*=}"; shift ;;
        --no-advertise) ADVERTISE=0; shift ;;
        --from)      [ $# -ge 2 ] || fail "--from needs a value (see --help)"; FROM="$2"; shift 2 ;;
        --from=*)    FROM="${1#*=}"; shift ;;
        --no-host-setup) HOST_SETUP=0; shift ;;
        --host-setup) HOST_SETUP_YES=1; shift ;;
        --no-model)  MODEL=0; shift ;;
        --no-app)    APP=0; shift ;;
        --dry-run)   DRY_RUN=1; shift ;;
        --undo-remote-login) UNDO_REMOTE_LOGIN=1; shift ;;
        --accept-untested-chip) shift ;; # Accepted for compatibility.
        -h|--help)   usage; exit 0 ;;
        *)           fail "unknown argument: $1 (see --help)" ;;
    esac
done

if [ -n "$FROM" ]; then
    [ -d "$FROM" ] || fail "--from: $FROM is not a directory."
    FROM="$(cd "$FROM" && pwd)"
    NEEDED="gzip awk"
else
    NEEDED="curl gzip awk"
fi
for tool in $NEEDED; do
    command -v "$tool" >/dev/null 2>&1 || fail "$tool is needed and was not found."
done
if command -v sha256sum >/dev/null 2>&1; then
    sha256() { sha256sum "$1" | awk '{print $1}'; }
elif command -v shasum >/dev/null 2>&1; then
    sha256() { shasum -a 256 "$1" | awk '{print $1}'; }
else
    fail "sha256sum (or shasum) is needed to check the downloads and was not found."
fi

# -- which machine ---------------------------------------------------------------------------

case "$(uname -s)" in
    Linux)  os="unknown-linux-gnu" ;;
    Darwin) os="apple-darwin" ;;
    *)      fail "this script installs on Linux and macOS; on Windows use install.ps1." ;;
esac
case "$(uname -m)" in
    aarch64|arm64) arch="aarch64" ;;
    x86_64|amd64)  arch="x86_64" ;;
    *)             fail "unsupported processor: $(uname -m)" ;;
esac
TARGET="$arch-$os"

# A GB10 is an arm64 Linux machine whose GPU says so. Eight machines are GB10s (NVIDIA's DGX
# Spark and the Acer, ASUS, Dell, Gigabyte, HP, Lenovo and MSI boxes) and each names itself
# differently in DMI ("GX10" on an ASUS Ascent), so the GPU is asked, never the vendor: by
# nvidia-smi, or, where no driver answers yet, by its PCI id (10de:2e12, the same chip in all).
is_gb10() {
    [ "$TARGET" = "aarch64-unknown-linux-gnu" ] || return 1
    if command -v nvidia-smi >/dev/null 2>&1 \
        && nvidia-smi --query-gpu=name --format=csv,noheader 2>/dev/null | grep -q "GB10"; then
        return 0
    fi
    for device in "${RAGON_PCI_DEVICES:-/sys/bus/pci/devices}"/*; do
        [ "$(cat "$device/vendor" 2>/dev/null)" = "0x10de" ] \
            && [ "$(cat "$device/device" 2>/dev/null)" = "0x2e12" ] && return 0
    done
    return 1
}

# An AMD Strix Halo (Ryzen AI Max, gfx1151) on x86-64 Linux is the second node platform. It is asked
# the same way, never by vendor string: its GPU on the PCI bus (1002:1586) and the compute driver's
# own topology naming the chip (gfx_target_version 110501 in a KFD node). Any other AMD APU is not a
# node: it gets the client, like every machine that is not a GB10.
is_strix_halo() {
    [ "$TARGET" = "x86_64-unknown-linux-gnu" ] || return 1
    local found=0 device node
    for device in "${RAGON_PCI_DEVICES:-/sys/bus/pci/devices}"/*; do
        if [ "$(cat "$device/vendor" 2>/dev/null)" = "0x1002" ] \
            && [ "$(cat "$device/device" 2>/dev/null)" = "0x1586" ]; then found=1; fi
    done
    [ "$found" = 1 ] || return 1
    for node in "${RAGON_KFD_NODES:-/sys/class/kfd/kfd/topology/nodes}"/*; do
        grep -Eq '^gfx_target_version[[:space:]]+110501[[:space:]]*$' "$node/properties" 2>/dev/null && return 0
    done
    return 1
}

# The Linux kernel a Strix Halo node needs: AMD's two KFD fixes for gfx1151 are in 6.18.4, in the
# Ubuntu 24.04 HWE kernel 6.17.0-19 and in the OEM kernel 6.14.0-1018 (specs/DREAMFERENCE_RAGON_AMD_NODES.md §7).
# kernel_meets_floor <uname -r>
kernel_meets_floor() {
    local release="$1" base abi major minor patch
    base="${release%%-*}"
    abi=0
    case "$release" in *-*) abi="${release#*-}"; abi="${abi%%[!0-9]*}" ;; esac
    IFS=. read -r major minor patch <<< "$base"
    major="${major%%[!0-9]*}"; minor="${minor%%[!0-9]*}"; patch="${patch%%[!0-9]*}"
    : "${major:=0}" "${minor:=0}" "${patch:=0}" "${abi:=0}"
    if [ "$major" -gt 6 ]; then return 0; fi
    [ "$major" -eq 6 ] || return 1
    if [ "$minor" -gt 18 ]; then return 0; fi
    if [ "$minor" -eq 18 ]; then [ "$patch" -ge 4 ]; return; fi
    if [ "$minor" -eq 17 ]; then [ "$abi" -ge 19 ]; return; fi
    if [ "$minor" -eq 14 ]; then [ "$abi" -ge 1018 ]; return; fi
    return 1
}

# The memory rule of a Strix Halo node, in bytes of the firmware's VRAM carve-out (mem_info_vram_total)
# and of the RAM Linux sees (MemTotal), from the amd-linux-gpu-memory-1 measurement: memory borrowed from
# system RAM is 4.5-7.3% slower to decode, 29-32% slower to prefill and loads 3-5x slower, so the weights,
# the drafter and the KV page pool must sit in the carve-out. Keep these equal to STRIX_* in
# dreamference/hardware/gpu_platform.py (a test does).
STRIX_MIN_VRAM_GB=60       # the least that starts one session; a 128 GB machine reserves 64 GiB (68.7 GB)
STRIX_FULL_MIN_RAM_GB=24   # Linux beside it
STRIX_ENTRY_MIN_RAM_GB=16

# Prints what the memory is on a Strix Halo and sets STRIX_TIER (full, entry or none) and STRIX_WHY.
# Reads /sys/class/drm/card*/device/mem_info_{vram,gtt}_total, /proc/meminfo and /proc/cmdline; the
# files can be re-pointed (RAGON_DRM_DIR, RAGON_MEMINFO, RAGON_CMDLINE) for the tests.
STRIX_TIER="none"
STRIX_WHY=""
strix_memory_facts() {
    local card vram gtt best_vram=0 best_gtt=0 ram_kb ram_avail_kb options token ram
    for card in "${RAGON_DRM_DIR:-/sys/class/drm}"/card*/device; do
        [ "$(cat "$card/vendor" 2>/dev/null)" = "0x1002" ] || continue
        vram="$(cat "$card/mem_info_vram_total" 2>/dev/null)" || continue
        gtt="$(cat "$card/mem_info_gtt_total" 2>/dev/null)" || gtt=0
        case "$vram$gtt" in *[!0-9]*|"") continue ;; esac
        if [ "$vram" -gt "$best_vram" ]; then best_vram="$vram"; best_gtt="$gtt"; fi
    done
    ram_kb="$(awk '/^MemTotal:/ {print $2; exit}' "${RAGON_MEMINFO:-/proc/meminfo}" 2>/dev/null || true)"
    ram_avail_kb="$(awk '/^MemAvailable:/ {print $2; exit}' "${RAGON_MEMINFO:-/proc/meminfo}" 2>/dev/null || true)"
    case "$ram_kb" in *[!0-9]*|"") ram_kb=0 ;; esac
    case "$ram_avail_kb" in *[!0-9]*|"") ram_avail_kb=0 ;; esac
    options=""
    for token in $(cat "${RAGON_CMDLINE:-/proc/cmdline}" 2>/dev/null || true); do
        case "$token" in amdgpu.*|ttm.*|amd_iommu*|iommu*|mem_encrypt*) options="$options $token" ;; esac
    done
    ram=$(( ram_kb * 1024 ))
    say "   memory: GPU carve-out $(( best_vram * 10 / 1073741824 / 10 )).$(( best_vram * 10 / 1073741824 % 10 )) GiB, GTT $(( best_gtt * 10 / 1073741824 / 10 )).$(( best_gtt * 10 / 1073741824 % 10 )) GiB, RAM seen by Linux $(( ram * 10 / 1073741824 / 10 )).$(( ram * 10 / 1073741824 % 10 )) GiB ($(( ram_avail_kb / 1048576 )) GiB available), machine $(( (ram + best_vram) / 1073741824 )) GiB"
    say "   kernel $(uname -r), command line options:${options:- none of amdgpu.*, ttm.*, iommu}"
    STRIX_TIER="none"
    local setting="the firmware's UMA Frame Buffer Size / iGPU Memory / Variable Graphics Memory (64 GB on a 128 GB machine; a 64 GB machine is client only)"
    if [ "$best_vram" -ge $(( STRIX_MIN_VRAM_GB * 1000000000 )) ] && [ "$ram" -ge $(( STRIX_FULL_MIN_RAM_GB * 1000000000 )) ]; then
        STRIX_TIER="full"
        say "   memory: the carve-out holds the model, its drafter and the KV pool: full speed."
    elif [ "$best_vram" -ge $(( STRIX_MIN_VRAM_GB * 1000000000 )) ] && [ "$ram" -ge $(( STRIX_ENTRY_MIN_RAM_GB * 1000000000 )) ]; then
        STRIX_TIER="entry"
        say "   memory: an entry node: fewer conversations at once."
    elif [ "$best_vram" -lt $(( STRIX_MIN_VRAM_GB * 1000000000 )) ]; then
        STRIX_WHY="the GPU carve-out is $(( best_vram * 10 / 1073741824 / 10 )).$(( best_vram * 10 / 1073741824 % 10 )) GiB, below the $STRIX_MIN_VRAM_GB GB the model, its drafter, the KV pool and the engine's reserve need. Set $setting. Ragon never runs silently from borrowed system RAM (about 30% slower to prefill, 5-7% slower to decode, 3-5x slower to load) and never changes firmware, the boot loader or kernel arguments"
    else
        STRIX_WHY="the carve-out is too large: Linux is left $(( ram * 10 / 1073741824 / 10 )).$(( ram * 10 / 1073741824 % 10 )) GiB of RAM, below the $STRIX_ENTRY_MIN_RAM_GB GB it needs beside the GPU's memory. Set $setting. Ragon never changes firmware, the boot loader or kernel arguments"
    fi
}

ROLE_DEFAULTED=0
case "$ROLE" in
    "")          if is_gb10; then ROLE="node"
                 elif is_strix_halo; then ROLE="node"; ROLE_DEFAULTED=1
                 else ROLE="client"; fi ;;
    client)      ;;
    node|both)   ROLE="node" ;;
    *)           fail "--role is client or node, not '$ROLE'." ;;
esac

# Run a Linux node's per-user setup as the account that invoked sudo. A piped
# script has no source path to reopen, so pass the same installer over stdin.
if [ "$ROLE" = node ] && [ "$os" = unknown-linux-gnu ] && [ -n "${SUDO_USER:-}" ] \
    && [ "${SUDO_UID:-0}" != 0 ] && [ "$(id -u)" = 0 ]; then
    {
        printf '%s\n' 'set -euo pipefail' 'unset DBUS_SESSION_BUS_ADDRESS' \
            'export XDG_RUNTIME_DIR="/run/user/$(id -u)"'
        declare -f ragon_install
        printf '%s\n' 'ragon_install "$@"'
    } | sudo -n -u "$SUDO_USER" -H -- bash -s -- "${installer_args[@]}"
    exit "$?"
fi

# -- the Mac node's checks, plan and model ----------------------------------------------------------

# The Mac node (specs/DREAMFERENCE_MAC_NODE.md §4, §6). The constants equal the fit table's apple-m5
# and apple-silicon min_os and min_memory_gb (scripts/fit/fit.sh) and ragon-rs/vectors/metal-recipes.json (a test keeps them equal).
MAC_PREFIX="${RAGON_MAC_PREFIX:-/usr/local/lib/ragon}"
MAC_STATE="${RAGON_MAC_STATE:-/Library/Application Support/Ragon}"
# Where the sidecars' own installer puts their daemons, data and logs (dreamference/chat/mac_sidecars.py).
MAC_LIBRARY="${RAGON_MAC_LIBRARY:-/Library}"
MAC_LABEL="ai.dreamference.ragon-node"
MAC_ROLE_USER="_ragon"
MAC_SSH_RECEIPT="$MAC_PREFIX/remote-login-enabled"
MAC_SSH_SETTINGS="System Settings > General > Sharing > Remote Login"
# The application firewall's tool (macOS); the tests point it elsewhere.
MAC_FIREWALL="${RAGON_MAC_FIREWALL:-/usr/libexec/ApplicationFirewall/socketfilterfw}"
MAC_FULL_SPEED_CHIP=5   # Apple M5 or later runs at full speed; older Apple silicon runs the engine's slower fallback
MAC_MIN_CHIP=2          # Apple M1 is client only
MAC_SLOWER_MIN_GB=48    # older Apple silicon needs this much for the full context (the fit table's min_memory_gb)
MAC_SUPPORT_NOTE="M2 or later is needed; M5: full speed; M2, M3 and M4 need at least 48 GB"
# The node's mode on older Apple silicon (owner ruling S29; docs/nodes/mac.md "Slower mode"):
# standard serves the memory's recipe; older caps the context at 64K tokens (RAGON_MAC_MODE=older: the
# largest size whose whole timing-table row passes the bar on older chips; the M5 class keeps its
# context); slower is older with one conversation at a time (RAGON_MAC_MODE=slower);
# slower-fp8 is slower with the projections as shipped (RAGON_METAL_PROJ=fp8). This one line switches
# it for every older chip; RAGON_MAC_MODE in the installer's environment overrides it on any chip.
MAC_OLDER_MODE=older
MAC_MODES="standard older slower slower-fp8"
MAC_OLDER_LABEL="Older-Mac mode: this Mac is older Apple silicon, so conversations are limited to 64K tokens of context"
MAC_SLOWER_LABEL="$MAC_OLDER_LABEL, and it serves one conversation at a time (a second one waits for the first)"
MAC_MIN_MACOS=27.2      # the engine release's floor (the fit table's min_os)
MAC_TIGHT_GB=48         # a Mac of this size starts with the fit check's little-room warning (its warn_memory_gb)
MAC_TIGHT_WARNING="This Mac has 48 GB of memory: the model fits, but there is little room for a long conversation."
# Said to an M5 or later from MAC_BY_HAND_MIN_GB to below MAC_TIGHT_GB, which the fit check counts as a
# client (scripts/fit/fit.sh), when nothing refuses it. Below MAC_BY_HAND_MIN_GB the model does not fit.
MAC_BY_HAND_MIN_GB=32
MAC_CLIENT_NOTE="The fit check counts this Mac as client only, because its memory is below 48 GB. Installed as a node by hand, expect one short conversation at a time."
MAC_SMALL_BELOW_GB=36   # below this the Mac starts with the warning (recipes: small_memory_below_gb)
MAC_SMALL_WARNING="This Mac has less memory than the model is sized for (36 GB). It starts, but expect one short conversation at a time and refused requests while other apps use memory."
# The model's pins: the same snapshot the GB10's server start downloads (the hardware registry; a
# test keeps them equal), and the release-hosted drafter and sparse head: <path under the state
# folder> <url> <sha256>.
MAC_MODEL_REPO="RadixArk/Qwen3.8-27B-NVFP4"
MAC_MODEL_REVISION="52d1adc5f38aa5ebf099c29ed7025ba34cfbb854"
MAC_HF="${RAGON_HF_ENDPOINT:-https://huggingface.co}"
MAC_MODEL_MARGIN_GB=8   # free space kept beyond the download, for the node's own logs and caches
MAC_ASSETS="${RAGON_MAC_ASSETS:-drafter/model.safetensors https://github.com/dreamference/ragon/releases/download/models-2026-11-01/qwen3.8-27b-dflash2-nvfp4-scalesearch.safetensors 5ec78f26b5254d46bd376b2127ce87d6dfb0b6653e01d6f36983cfd3fdc35f4b
drafter/config.json https://github.com/dreamference/ragon/releases/download/models-2026-11-01/qwen3.8-27b-dflash2-nvfp4-scalesearch.config.json 6bf5936c68d432db3c8408d5836dc32e05dc3c4be538eb3e576439186262b186
drafter/hf_quant_config.json https://github.com/dreamference/ragon/releases/download/models-2026-11-01/qwen3.8-27b-dflash2-nvfp4-scalesearch.hf_quant_config.json 7aa6b31ef6cde1cf7c5489f3a4920be2f5ff1cd2a56e9c5ae1096ae7c94a58bb
drafter/sparse-head/model.safetensors https://github.com/dreamference/ragon/releases/download/models-2026-11-01/qwen3.8-27b-sparse-head.safetensors 4dda4169bfbefc62082bd46ba21fa90579dd6bd763b92570a52b016b92d1e83a}"

# A probe's answer, or nothing: every probe is read-only and runs as this user.
probe() { "$@" 2>/dev/null || true; }
# The install record's first line (ragon-rs/src/install_record.rs); a file without it, whole and to the byte
# as the uninstaller reads it, is somebody else's, and so is a link. $( ) would drop a NUL and the newline.
RECORD_HEADER="ragon-install-record	1"
record_bytes() { od -An -v -tx1 | tr -d ' \n'; }
is_record() {
    local record="$1"
    shift
    "$@" test -f "$record" 2>/dev/null < /dev/null && "$@" test ! -L "$record" 2>/dev/null < /dev/null \
        && [ "$(probe "$@" head -c $((${#RECORD_HEADER} + 1)) "$record" | record_bytes)" = "$(printf '%s\n' "$RECORD_HEADER" | record_bytes)" ]
}
# record_lines: what the record $1 has so far, or the header when there is none. A line that a stopped run cut
# short is left out, so the next one does not run into it.
record_lines() {
    local record="$1"
    shift
    if "$@" test ! -e "$record" 2>/dev/null < /dev/null; then printf '%s\n' "$RECORD_HEADER"
    elif [ "$("$@" tail -c 1 "$record" | record_bytes)" = 0a ]; then "$@" cat "$record"
    else LC_ALL=C "$@" sed '$d' "$record"; fi
}
# record_put <record> [sudo]: puts its input in place as the record, whole or not at all, through a new file
# whose name nothing has: the folder may be shared. The same as `PUT` in ragon-rs/src/install_record.rs.
RECORD_PUT='new="$(mktemp "$1.XXXXXX")" || exit 1; cat > "$new" && if [ -f "$1" ] && [ ! -L "$1" ]; then set -- "$1" $(stat -c "%u:%g %a" "$1" 2>/dev/null || stat -f "%u:%g %Lp" "$1") && chown "$2" "$new" && chmod "$3" "$new"; else chmod 0644 "$new"; fi && mv -f "$new" "$1" || { rm -f "$new"; exit 1; }'
record_put() {
    local record="$1"
    shift
    "$@" sh -c "$RECORD_PUT" sh "$record"
}

# take_lock <descriptor> <seconds>: the kernel's lock on an open file or folder, the one `ragon update` takes
# too (`flock`). It ends with this process, however that ends. 1: somebody else has it, also after that many
# seconds; 2: it cannot be taken here. A Mac has no flock, but perl; lockf is the BSDs' own.
#
# Hold the client's `bin/.install.lock` until its VERSION is published. A Linux node also tries the
# virtualenv's folder without waiting. The Mac node's `install.flock` is separate.
take_lock() {
    local left="$2" got
    while :; do
        got=0
        if command -v flock > /dev/null 2>&1; then flock -n "$1" || got=$?
        elif command -v perl > /dev/null 2>&1; then
            # 6: exclusive, and no waiting. 11 and 35: "somebody has it" on Linux and on a Mac.
            perl -e 'open(my $file, "<&=", $ARGV[0]) or exit 3; exit 0 if flock($file, 6); exit(($! == 11 || $! == 35) ? 1 : 3)' "$1" || got=$?
        elif command -v lockf > /dev/null 2>&1; then lockf -s -t 0 "$1" || got=$?
        else return 2; fi
        case "$got" in 0) return 0 ;; 1|75) ;; *) return 2 ;; esac
        [ "$left" -gt 0 ] || return 1
        sleep 1
        left=$((left - 1))
    done
}

# Read the current setting without sudo or Full Disk Access. An unknown state is never writable.
mac_remote_login_state() {
    local jobs
    jobs="$(launchctl print-disabled system 2>/dev/null)" || return 1
    printf '%s\n' "$jobs" | awk '
        $1 == "\"com.openssh.sshd\"" && $2 == "=>" {
            if ($3 == "disabled" || $3 == "true") print "off"
            if ($3 == "enabled" || $3 == "false") print "on"
        }
    '
}

# The switch for pairing by request, as the ragon that was just installed reads it: this script has no
# reader of config.toml of its own. Any answer but a clear yes is off, also none at all.
mac_pairing_enabled() {
    local features
    features="$("$MAC_PREFIX/bin/ragon" node features 2>/dev/null < /dev/null)" || return 1
    case "$features" in *'"node_pairing_v2": true'*) return 0 ;; esac
    return 1
}

mac_consent() (
    local answer
    if ( : < /dev/tty ) 2>/dev/null; then
        exec < /dev/tty > /dev/tty || return 1
    elif [ ! -t 0 ]; then
        return 1 # no terminal for consent
    fi
    printf '%s\n' "$@" && IFS= read -r answer && { [ "$answer" = y ] || [ "$answer" = Y ]; }
)

# Serialize installer changes and re-read the service after the user answers. Record the known
# prior state before running systemsetup so an interrupted enable still has an undo path. The lock
# is the kernel's, on an open file: it ends with this process, so a crash or a power loss leaves
# nothing that blocks the undo. The file itself stays.
mac_change_remote_login() (
    local target="$1" lock="$MAC_PREFIX/remote-login.flock" state
    mac_sound "$MAC_PREFIX" >> "$LOG" || return 1
    { mac_root touch "$lock" && mac_root chmod 0644 "$lock"; } || return 1
    { exec 9< "$lock"; } 2>> "$LOG" || return 1
    lockf -s -t 0 9 2>> "$LOG" || { echo "another installer is changing Remote Login" >> "$LOG"; return 1; }
    # The lock of earlier installers was a folder, which outlived a power loss.
    [ ! -d "$MAC_PREFIX/remote-login.lock" ] || mac_root rmdir "$MAC_PREFIX/remote-login.lock" || return 1
    state="$(mac_remote_login_state)" || return 1
    if [ "$target" = on ]; then
        [ "$state" = off ] || return 1
        mac_root mkdir -p "$MAC_SSH_RECEIPT" || return 1
        mac_root /usr/sbin/systemsetup -setremotelogin on || true
        state="$(mac_remote_login_state)" || return 1
        [ "$state" = on ] && return 0
        if [ "$state" = off ]; then mac_root rmdir "$MAC_SSH_RECEIPT"; fi
        return 1
    fi
    [ -d "$MAC_SSH_RECEIPT" ] || return 1
    case "$state" in
        on) mac_root /usr/sbin/systemsetup -f -setremotelogin off || true
            [ "$(mac_remote_login_state)" = off ] || return 1 ;;
        off) ;;
        *) return 1 ;;
    esac
    mac_root rmdir "$MAC_SSH_RECEIPT"
)

# What the node needs of this Mac's settings, in one report with one question
# (ragon-rs/supervisor/src/host_setup_mac.rs). With nobody to ask it is the report alone, unless
# --host-setup is the yes. An earlier release's ragon has no such step and sets the power itself.
mac_host_setup() {
    local ragon="$MAC_PREFIX/bin/ragon" code=0
    [ "$HOST_SETUP" = 1 ] || return 0
    # It answers with its usage as an error: on standard error, and with exit code 2.
    case "$("$ragon" server --help 2>&1 < /dev/null || true)" in *"server setup"*) ;; *) return 0 ;; esac
    say ""
    if [ "$HOST_SETUP_YES" = 1 ]; then
        $SUDO "$ragon" server setup --yes < /dev/null || code=$?
    elif ( : < /dev/tty ) 2>/dev/null; then
        $SUDO "$ragon" server setup < /dev/tty > /dev/tty 2>&1 || code=$?
    else
        "$ragon" server setup --plan < /dev/null || code=$?
    fi
    case "$code" in
        0) step done "this Mac's settings are as the node needs them" ;;
        3) step todo "this Mac's settings: nothing was changed. To set them, run \`sudo $ragon server setup\`" ;;
        4) step todo "this Mac's settings: something is missing that Ragon cannot set (named above)" ;;
        *) step failed "this Mac's settings were not all set (named above). Run \`sudo $ragon server setup\` again" ;;
    esac
}

# Pairing that is on by default is offered until this Mac has answered what it is: one that works alone by
# its own answer, or follows a primary, is not asked again at every run. A user who names the switch is.
mac_pairing_open() {
    mac_pairing_enabled || return 1
    ! grep -q 'node_pairing_v2' "$NODE_CONFIG/config.toml" 2>/dev/null || return 0
    [ ! -e "$NODE_CONFIG/install-kind" ] && ! has_role && ! mac_daemon_pinned
}

mac_offer_remote_login() {
    [ "$HOST_SETUP" = 1 ] || return 0
    if [ "$INSTALL_KIND" = join ]; then mac_pairing_enabled || return 0; else mac_pairing_open || return 0; fi
    [ "$(mac_remote_login_state)" = off ] || return 0
    if mac_consent \
        "macOS Remote Login (SSH) lets accounts allowed by macOS sign in over the network." \
        "This starts the SSH service using the Mac's existing access settings." \
        "Enable Remote Login (SSH)? [y/N]"; then
        # Read again: the person may have turned pairing off while the question stood there.
        if ! mac_pairing_enabled; then
            step todo "Remote Login (SSH) was left off: node pairing was switched off in $NODE_CONFIG/config.toml"
            return 0
        fi
        if mac_change_remote_login on; then
            step done "Remote Login (SSH) enabled. Undo locally with bash install.sh --role node --undo-remote-login, or use $MAC_SSH_SETTINGS."
        else
            # The node is installed and works. macOS refuses the change from a terminal without Full
            # Disk Access, so this is a setting left to the user, not a failed install.
            step todo "Remote Login (SSH) could not be confirmed as switched on. To pair this Mac, switch it on in $MAC_SSH_SETTINGS (details: $LOG)."
        fi
    fi
}

# Lets the person here ask an existing primary to take this Mac in (`ragon node request`), as the
# Linux node's install does. The questions and the comparison code go to the terminal only, never
# into the install log, and whatever comes of it the node stays installed.
mac_offer_pairing() {
    [ "$HOST_SETUP" = 1 ] || return 0
    mac_pairing_open || return 0
    ( : < /dev/tty ) 2>/dev/null || return 0 # nobody to ask
    if [ "$(mac_remote_login_state)" != on ]; then
        step todo "pairing: a primary reaches this Mac over Remote Login (SSH). To ask one, switch it on in $MAC_SSH_SETTINGS, then run \`ragon node request\`."
        return 0
    fi
    "$MAC_PREFIX/bin/ragon" node request --installer < /dev/tty > /dev/tty 2>&1 || true
}

mac_undo_remote_login() {
    [ -d "$MAC_SSH_RECEIPT" ] || { say "The installer has no Remote Login (SSH) change to undo."; return 0; }
    [ -z "${SSH_CONNECTION:-}${SSH_CLIENT:-}${SSH_TTY:-}" ] \
        || fail "Undo Remote Login locally on the Mac. Disabling it can disconnect SSH sessions."
    # sudo drops the SSH session's variables, so under it an SSH session cannot be told apart.
    [ -z "${SUDO_USER:-}" ] \
        || fail "Run the undo without sudo, in a terminal on the Mac: it asks for the administrator password itself."
    mac_consent "Turning off macOS Remote Login (SSH) blocks network SSH sign-ins and may disconnect SSH sessions." \
        "Restore Remote Login (SSH) to off? [y/N]" || return 0
    SUDO=""
    if [ "$(id -u)" != 0 ]; then
        sudo -v || fail "Undo needs administrator permission. Use $MAC_SSH_SETTINGS."
        SUDO="sudo -n"
    fi
    mkdir -p "$LOG_DIR"
    mac_change_remote_login off || fail "Could not undo Remote Login (SSH). See $LOG or use $MAC_SSH_SETTINGS."
    say "Remote Login (SSH) restored to off."
}

# Runs every check, says what it found and changes nothing. A check that rules the Mac out goes into
# MAC_REFUSALS (one per line); the rest is told and goes on.
MAC_REFUSALS=""
MAC_MEM_GB=0
MAC_SLOWER=0
MAC_MODE=standard
refuse_mac() { MAC_REFUSALS="$MAC_REFUSALS$1
"; say "  ❌ $1"; }
mac_node_checks() {
    local value major gb cap filevault batt iface wifi_dev chip full_speed=0
    say "🔎 Checking this Mac (nothing is changed) ..."

    chip="$(probe sysctl -n machdep.cpu.brand_string)"
    if [ "$(probe sysctl -n hw.optional.arm64)" != 1 ]; then
        refuse_mac "not Apple silicon: the Metal engine runs on M-series Macs only"
    else
        case "$chip" in
            "Apple M"[0-9]*)
                value="${chip#Apple M}"; value="${value%%[!0-9]*}"
                if [ "$value" -lt "$MAC_MIN_CHIP" ]; then
                    refuse_mac "$chip: a Mac node needs an Apple M2 or later chip; this Mac can use Ragon as a client of a node"
                elif [ "$value" -ge "$MAC_FULL_SPEED_CHIP" ]; then full_speed=1; say "  ✅ $chip (full speed)"
                else MAC_SLOWER=1; say "  ✅ $chip"; fi ;;
            *) refuse_mac "the chip is unknown ('$chip'); the Metal engine runs on Apple M-series chips ($MAC_SUPPORT_NOTE)" ;;
        esac
    fi
    if [ "$MAC_SLOWER" = 1 ]; then MAC_MODE="$MAC_OLDER_MODE"; fi
    MAC_MODE="${RAGON_MAC_MODE:-$MAC_MODE}"
    case " $MAC_MODES " in
        *" $MAC_MODE "*) mac_mode_label ;;
        *) refuse_mac "RAGON_MAC_MODE=$MAC_MODE: the node takes one of: $MAC_MODES" ;;
    esac

    value="$(probe sw_vers -productVersion)"
    major="${value%%.*}"
    minor="${value#*.}"; [ "$minor" = "$value" ] && minor=0; minor="${minor%%.*}"
    case "$major" in
        ''|*[!0-9]*) refuse_mac "macOS version unknown (sw_vers answered '$value'); the engine needs macOS $MAC_MIN_MACOS or later" ;;
        *) case "$minor" in ''|*[!0-9]*) minor=0 ;; esac
           if [ "$major" -gt "${MAC_MIN_MACOS%%.*}" ] || { [ "$major" -eq "${MAC_MIN_MACOS%%.*}" ] && [ "$minor" -ge "${MAC_MIN_MACOS#*.}" ]; }; then say "  ✅ macOS $value"
           else refuse_mac "macOS $value: the engine needs macOS $MAC_MIN_MACOS or later"; fi ;;
    esac

    value="$(probe sysctl -n hw.memsize)"
    case "$value" in ''|*[!0-9]*) value=0 ;; esac
    gb=$((value / 1073741824))
    MAC_MEM_GB="$gb"
    # The launcher's rule (ragon-rs/src/metal_recipe.rs): below MAC_SMALL_BELOW_GB its warning, and the
    # install goes on; only a size the Mac does not report is refused. MAC_TIGHT_GB: the fit check's warning.
    if [ "$gb" -le 0 ]; then
        refuse_mac "memory: the size is unknown (sysctl hw.memsize gave no number)"
    elif [ "$MAC_SLOWER" = 1 ] && [ "$gb" -lt "$MAC_SLOWER_MIN_GB" ]; then
        refuse_mac "memory: $gb GB is not enough for this chip: older Apple silicon needs at least $MAC_SLOWER_MIN_GB GB for the full context ($MAC_SUPPORT_NOTE)"
    elif [ "$full_speed" = 1 ] && [ "$gb" -lt "$MAC_SMALL_BELOW_GB" ]; then
        say "  ⚠️  memory: $gb GB. $MAC_SMALL_WARNING"
    elif [ "$gb" -eq "$MAC_TIGHT_GB" ] && { [ "$full_speed" = 1 ] || [ "$MAC_SLOWER" = 1 ]; }; then
        say "  ⚠️  memory: $gb GB. $MAC_TIGHT_WARNING"
    else
        say "  ✅ memory: $gb GB"
    fi
    cap="$(probe sysctl -n iogpu.wired_limit_mb)"
    case "$cap" in
        ''|0) say "  ✅ GPU working-set cap: macOS's default" ;;
        *[!0-9]*) say "  ⚠️  GPU working-set cap: unreadable ('$cap')" ;;
        *) say "  ⚠️  GPU working-set cap raised by hand to $cap MB (iogpu.wired_limit_mb); Ragon reads it and never changes it" ;;
    esac

    filevault="$(probe fdesetup status)"
    case "$filevault" in
        *"is On"*) say "  ⚠️  FileVault is on: after a restart or a power cut the node waits until someone unlocks the disk (your choice; FileVault stays as it is)" ;;
        *"is Off"*) say "  ✅ FileVault is off: the node comes back by itself after a restart" ;;
        *) say "  ⚠️  FileVault: state unknown" ;;
    esac

    case "$(mac_remote_login_state)" in
        on) say "  ✅ Remote Login is on" ;;
        off) say "  ⚠️  Remote Login is off: pairing and jobs reach the node over SSH. See $MAC_SSH_SETTINGS." ;;
        *) say "  ⚠️  Remote Login: state unknown; see $MAC_SSH_SETTINGS." ;;
    esac

    if [ -n "$(probe xcode-select -p)" ]; then
        say "  ✅ Command Line Tools"
    else
        refuse_mac "the Command Line Tools are missing (git and python3 for the node): run \`xcode-select --install\`, then this again"
    fi

    # After the last check that can refuse: a refused Mac is not told it can be installed.
    if [ -z "$MAC_REFUSALS" ] && [ "$full_speed" = 1 ] && [ "$gb" -ge "$MAC_BY_HAND_MIN_GB" ] && [ "$gb" -lt "$MAC_TIGHT_GB" ]; then
        say "  ℹ️  $MAC_CLIENT_NOTE"
    fi

    batt="$(probe pmset -g batt)"
    case "$batt" in
        *InternalBattery*) say "  ⚠️  a laptop: a node here is served while it is on its charger" ;;
        *) say "  ✅ a desktop Mac" ;;
    esac
    case "$batt" in *"'Battery Power'"*) say "  ⚠️  running on battery now" ;; esac

    iface="$(probe route -n get default | awk '/interface:/ {print $2; exit}')"
    wifi_dev="$(probe networksetup -listallhardwareports | awk '/^Hardware Port: (Wi-Fi|AirPort)/ {w = 1; next} w && /^Device:/ {print $2; exit}')"
    if [ -z "$iface" ]; then
        say "  ⚠️  no default route: the node is reached over the network"
    elif [ -n "$wifi_dev" ] && [ "$iface" = "$wifi_dev" ]; then
        say "  ⚠️  on Wi-Fi ($iface): a cable is steadier for a node that others reach"
    else
        say "  ✅ on a cable ($iface)"
    fi
}

# What an install does, for --dry-run: every step, in order, and the one sudo for the middle ones.
mac_plan() {
    say ""
    say "📋 An install (bash install.sh --role node) would:"
    if [ "$APP" = 1 ]; then
        say "  1. install the client: ragon and its commands in $INSTALL_DIR/bin, the desktop app"
    else
        say "  1. install the client: ragon and its commands in $INSTALL_DIR/bin (--no-app: no desktop app)"
    fi
    say "  2. ask for sudo once, now, for steps 4 to 7 (over SSH, on its terminal)"
    say "  3. download the engine (ragon-engine-macos-arm64-<version>.tar.gz) and check it against SHA256SUMS"
    say "     before anything is placed; a release without it installs nothing"
    say "  4. unpack it, root-owned, under $MAC_PREFIX, with a root-owned copy of ragon"
    say "  5. create the hidden role account $MAC_ROLE_USER (no shell, no password) and $MAC_STATE"
    if [ "$MODEL" = 1 ]; then
        say "  6. download the model into $MAC_STATE/node: $MAC_MODEL_REPO at $MAC_MODEL_REVISION,"
        say "     the DFlash2 drafter and its sparse head (the free space is checked first; a stopped"
        say "     download resumes when this is run again)"
    else
        say "  6. (--no-model: no model)"
    fi
    if [ "$ADVERTISE" = 1 ]; then
        say "  7. write the node id in $MAC_STATE/.config/dreamference/node-id: the node is advertised"
        say "     on the local network (Bonjour), so \`ragon\` on your other computers finds it"
    else
        say "  7. (--no-advertise: no node id, the node is not advertised)"
    fi
    say "  8. run \`ragon server install\`: the LaunchDaemon $MAC_LABEL, started at every boot as $MAC_ROLE_USER;"
    say "     the model listens on port 8000 on the local network"
    [ "$MAC_MODE" = standard ] || say "     in the mode $MAC_MODE: $(mac_label_text)"
    say "  9. say which settings of this Mac the node needs changed (power on mains) and ask once; without a"
    say "     terminal it only says so (--host-setup is the yes, --no-host-setup leaves it out)"
    say "  (no egress audit on a Mac yet: \`ragon audit egress\` is the Windows one, strace is Linux's)"
    say ""
    say "Nothing was changed."
}

# mac_account <name> <real name> <shell> <home>: a hidden account and its group, no password. The
# first id from 401 to 499 that no user and no group holds.
free_id() {
    local used id=401
    used="$({ probe dscl . -list /Users UniqueID; probe dscl . -list /Groups PrimaryGroupID; } | awk '{print $2}')"
    while [ "$id" -lt 500 ]; do
        printf '%s\n' "$used" | grep -qx "$id" || { echo "$id"; return 0; }
        id=$((id + 1))
    done
    return 1
}
# mac_node_id: prints the node id, writing it first if there is none. The daemon's HOME is
# $MAC_STATE (NODE_HOME in ragon-rs/supervisor/src/macos_launchd.rs), so the supervisor reads it
# from $MAC_STATE/.config/dreamference/node-id and advertises the node with it (§4.4); without it
# nothing is advertised. Written once: clients remember a node by its id.
mac_node_id() {
    local id
    mac_root install -d -m 0755 -o "$MAC_ROLE_USER" -g "$MAC_ROLE_USER" "$MAC_STATE/.config" || return 1
    id="$(mac_file .config size dreamference/node-id)" || return 1
    if [ -n "$id" ]; then
        id="$(mac_file .config read dreamference/node-id | head -n 1 | tr -d '[:space:]')" || return 1
    fi
    if [ -z "$id" ]; then
        id="$({ uuidgen 2>/dev/null || cat /proc/sys/kernel/random/uuid; } | tr 'A-Z' 'a-z' | tr -d '[:space:]')"
        [ -n "$id" ] || return 1
        mac_file .config write dreamference/node-id "$id" || return 1
    fi
    printf '%s\n' "$id"
}
mac_account() {
    local id
    id="$(probe dscl . -read "/Users/$1" UniqueID | awk '{print $2; exit}')"
    if [ -n "$id" ] && [ "$(probe dscl . -read "/Users/$1" IsHidden | awk '{print $2; exit}')" = 1 ]; then return 0; fi
    # A half-made account (an earlier run stopped) is finished with its own id; the sets are idempotent.
    if [ -z "$id" ]; then
        id="$(free_id)" || return 1
        mac_note account "$id" "$1" || return 1
        if ! probe dscl . -list /Groups PrimaryGroupID | awk '{print $1}' | grep -qx "$1"; then
            mac_note group "$id" "$1" || return 1
        fi
    fi
    mac_root dscl . -create "/Groups/$1" PrimaryGroupID "$id" \
        && mac_root dscl . -create "/Groups/$1" Password '*' \
        && mac_root dscl . -create "/Users/$1" UniqueID "$id" \
        && mac_root dscl . -create "/Users/$1" PrimaryGroupID "$id" \
        && mac_root dscl . -create "/Users/$1" UserShell "$3" \
        && mac_root dscl . -create "/Users/$1" NFSHomeDirectory "$4" \
        && mac_root dscl . -create "/Users/$1" RealName "$2" \
        && mac_root dscl . -create "/Users/$1" Password '*' \
        && mac_root dscl . -create "/Users/$1" IsHidden 1
}

# The install record: what this script puts on the Mac, so that `ragon uninstall --node` removes that and
# nothing else (the format is in ragon-rs/src/install_record.rs). A folder, an account or a file that a
# person may have is noted only when it is not there yet, and before it is made; a file that every run
# writes over is noted each time.
MAC_RECORD="$MAC_PREFIX/ragon-install-record"
MAC_RECORDED=0  # 1: it has Ragon's header, so lines may go into it
# What the daemon and the pairing write in the node's folder, and in the two folders of settings.
MAC_NODE_DATA="launchd.log engine.log supervisor.log status.txt status.txt.tmp stop sidecars.txt pmset-before.txt follows.json"
MAC_NODE_CONFIG="node-id node-advertise.json node-power.json joins-cluster primary-jwt.pub.pem paired-job-user service-key follows.json"
MAC_NODE_TLS="node.pem primary.pem trust.pem"
mac_absent() { [ "$($SUDO sh -c '[ -e "$1" ] || [ -L "$1" ] || echo absent' sh "$1" 2>/dev/null < /dev/null)" = absent ]; }
mac_note() {  # <kind> <value> <path>
    [ "$MAC_RECORDED" = 1 ] || return 1
    printf '%s\t%s\t%s\n' "$1" "$2" "$3" | $SUDO tee -a "$MAC_RECORD" 2>> "$LOG" > /dev/null
}
mac_note_new() {  # <kind> <path>...: those that are not there
    [ "$MAC_RECORDED" = 1 ] || return 1
    $SUDO sh -c 'kind="$1"; record="$2"; shift 2
        for path in "$@"; do
            [ -e "$path" ] || [ -L "$path" ] || printf "%s\t-\t%s\n" "$kind" "$path"
        done >> "$record"' sh "$1" "$MAC_RECORD" "${@:2}" 2>> "$LOG" < /dev/null
}
mac_note_dirs() {  # <root> <path>: the folders of <path> below <root>
    local dir="$1" rest="${2#"$1"/}/" dirs=()
    while [ -n "$rest" ]; do dir="$dir/${rest%%/*}"; rest="${rest#*/}"; dirs+=("$dir"); done
    mac_note_new dir "${dirs[@]}"
}
mac_record_begin() {
    local older=0 lines
    if mac_absent "$MAC_RECORD"; then
        # A node of a release that kept no record: the uninstaller leaves and names what that release made.
        if ! mac_absent "$MAC_PREFIX/engine" || ! mac_absent "$MAC_PREFIX/bin/ragon"; then older=1; fi
    elif ! is_record "$MAC_RECORD" $SUDO; then
        say "⚠️  $MAC_RECORD is not an install record of this version's; it stays as it is. Look whose it is, and move it away before you run this again."
        return 1
    fi
    # Not through a file of the user's: `ragon uninstall --node` removes what root's record names.
    lines="$(record_lines "$MAC_RECORD" $SUDO)" \
        && printf '%s\n' "$lines" | record_put "$MAC_RECORD" $SUDO 2>> "$LOG" || return 1
    # Lines are appended from here on: a record that was read-only gets its owner's write bit, and no other.
    mac_root chmod u+w "$MAC_RECORD" || return 1
    MAC_RECORDED=1
    if [ "$older" = 1 ]; then mac_note older - "$MAC_PREFIX" || return 1; fi
    if [ "$MAC_PREFIX_MADE" = 1 ]; then mac_note dir - "$MAC_PREFIX" || return 1; fi
    mac_note root prefix "$MAC_PREFIX" && mac_note root state "$MAC_STATE" && mac_note root library "$MAC_LIBRARY"
}
# mac_note_state: the node's folders and what the daemon will write in them.
mac_note_state() {
    local node="$MAC_STATE/node" config tls name data=()
    for name in $MAC_NODE_DATA; do data+=("$node/$name"); done
    for config in "$MAC_STATE/.config/dreamference" "$node/.config/dreamference"; do
        for name in $MAC_NODE_CONFIG; do data+=("$config/$name"); done
    done
    for tls in "$MAC_STATE/.local/share/dreamference/cluster-tls" "$node/.local/share/dreamference/cluster-tls"; do
        for name in $MAC_NODE_TLS; do data+=("$tls/$name"); done
    done
    mac_note_new dir "$MAC_STATE" "$node" "$node/logs" "$MAC_STATE/jobs" \
        && mac_note_dirs "$MAC_STATE" "$MAC_STATE/.config/dreamference" \
        && mac_note_dirs "$MAC_STATE" "$MAC_STATE/.local/share/dreamference/cluster-tls" \
        && mac_note_dirs "$node" "$node/.config/dreamference" \
        && mac_note_dirs "$node" "$node/.local/share/dreamference/cluster-tls" \
        && mac_note_new data "${data[@]}"
}
# mac_note_engine: writes the record of the unpacked engine folder $1 into it.
mac_note_engine() {
    local sum="shasum -a 256"
    command -v shasum >/dev/null 2>&1 || sum=sha256sum
    mac_root sh -c 'cd "$1" && {
            printf "ragon-install-record\t1\n"
            find . -mindepth 1 -type d | sed "s|^\./|dir	-	|"
            find . -type f ! -path ./.install-record -exec $2 {} + | sed -n "s|^\([0-9a-f]*\)  \./|file	\1	|p"
        } > .install-record && chmod 0644 .install-record' sh "$1" "$sum"
}
# The sidecars' installer keeps what it finds, so what it will make is noted before it runs, and the
# search settings (a person may have their own) afterwards, with their sha256.
MAC_NEW_SETTINGS=0
mac_note_sidecars() {
    local data="$MAC_LIBRARY/Application Support/Ragon" logs="$MAC_LIBRARY/Logs/Ragon" label
    MAC_NEW_SETTINGS=0
    if mac_absent "$data/searxng/settings.yml"; then MAC_NEW_SETTINGS=1; fi
    mac_note_new dir "$data" "$data/searxng" "$data/images" "$data/speech" "$data/images-data" "$data/images-data/data" "$logs" \
        && mac_note_new data "$data/images-data/secret" "$logs/searxng.log" "$logs/images.log" "$logs/speech.log" || return 1
    for label in "ragon-searxng	searxng" "ragon.images	images" "ragon.speech	speech"; do
        mac_note daemon "ai.dreamference.${label%	*}" "$data/${label#*	}" || return 1
    done
}
mac_note_settings() {
    local settings="$MAC_LIBRARY/Application Support/Ragon/searxng/settings.yml"
    [ "$MAC_NEW_SETTINGS" = 1 ] && ! mac_absent "$settings" || return 0
    mac_note file "$(mac_sha "$settings")" "$settings"
}

# Every change outside the home folder goes through "$SUDO" (asked for once), logged.
mac_root() { $SUDO "$@" >> "$LOG" 2>&1 < /dev/null; }

mac_install_daemon() {
    # The launcher sets up its Ragon home before it dispatches the server command.
    local root_account_home=~root
    local root_home=(env -u CODEX_HOME "HOME=$root_account_home")
    [ -z "$SUDO" ] || root_home=(-H env -u CODEX_HOME)
    mac_root "${root_home[@]}" $(mac_mode_env) "$MAC_PREFIX/bin/ragon" server install --jobs-dir "$MAC_STATE/jobs"
}

# Root's own folders: nobody but root may be able to change one, or put another in its place, so every
# folder from / down is root's, closed to others and no link. What cannot be read is a no. A folder where
# all may add but only the owner removes (/tmp's) is good on the way to one that is there, not at the end.
# An access list may refuse, or allow reading; a volume that ignores owners has nothing to trust.
MAC_SOUND='
own="$(id -u)" && volumes="$(mount)" && [ -n "$volumes" ] || { echo "the volumes of this Mac cannot be read"; exit 1; }
no() { printf "%s %s\n" "$at" "$1"; exit 1; }
for path in "$@"; do
    at="$path"; shared=0
    case "$path/" in *//*|*/../*|*/./*|*"
"*) no "is no plain path" ;; /*) ;; *) no "is no full path" ;; esac
    at=""; rest="$path"
    while :; do
        at="${at%/}/${rest%%/*}"
        if [ ! -e "$at" ] && [ ! -L "$at" ]; then
            [ "$shared" = 0 ] || no "is not there yet, and everybody can make it"
            break
        fi
        list="$(LC_ALL=C ls -lden "$at")" && [ -n "$list" ] || no "cannot be read"
        why="$(printf "%s\n" "$list" | awk -v own="$own" "
            NR == 1 {
                kind = substr(\$1, 1, 1); marked = \$1 ~ /[+]\$/
                if (kind == \"l\") why = \"is a link\"
                else if (kind != \"d\") why = \"is no folder\"
                else if (\$3 != 0 && \$3 != own) why = \"belongs to user \" \$3 \", not to root\"
                else if (substr(\$1, 6, 1) != \"-\" || substr(\$1, 9, 1) != \"-\")
                    why = substr(\$1, 10, 1) ~ /[tT]/ ? \"shared\" : \"can be changed by others than root\"
                next
            }
            {
                lines++
                if (\$(NF - 1) == \"deny\") next
                bad = \$(NF - 1) != \"allow\"
                n = split(\$NF, right, \",\")
                for (i = 1; i <= n; i++)
                    if (right[i] !~ /^(list|search|read|execute|readattr|readextattr|readsecurity|file_inherit|directory_inherit|limit_inherit|only_inherit)\$/) bad = 1
                if (bad) listed = \"has an access list that lets others than root change it\"
            }
            END {
                if (NR == 0 || (marked && !lines)) listed = \"has an access list that cannot be read\"
                print (listed != \"\" && (why == \"\" || why == \"shared\")) ? listed : why
            }")" || no "cannot be checked"
        shared=0
        case "$why" in
            "") ;;
            shared) [ "$at" != "$path" ] || no "can be changed by others than root"; shared=1 ;;
            *) no "$why" ;;
        esac
        printf "%s\n" "$volumes" | AT="$at" awk "
            /[(,] *noowners *[,)]/ && (index(\$0, \" on \" ENVIRON[\"AT\"] \" (\") || index(\$0, \" on /System/Volumes/Data (\")) { bad = 1 }
            END { exit bad }" || no "is on a volume that ignores owners"
        [ "$at" != "$path" ] || break
        if [ "$at" = / ]; then rest="${path#/}"; else rest="${path#"$at"/}"; fi
    done
done'
# mac_sound <folder>...: 0 when they are root's own, else 1 with the reason.
mac_sound() {
    local why
    if why="$($SUDO sh -c "$MAC_SOUND" sh "$@" 2>> "$LOG" < /dev/null)"; then return 0; fi
    printf '%s\n' "${why:-$1 cannot be checked}"
    return 1
}
# mac_folder <folder>: root's folder, and those that are missing on the way to it.
mac_folder() {
    local at="" rest="${1#/}/"
    mac_sound "$1" >> "$LOG" || return 1
    while [ -n "$rest" ]; do
        at="$at/${rest%%/*}"; rest="${rest#*/}"
        if [ -z "$rest" ] || mac_absent "$at"; then
            mac_root install -d -m 0755 -o root -g wheel "$at" || return 1
        fi
    done
}

# One installer at a time changes the node: the lock is the kernel's, on an open file, and ends with this
# process. It comes before the record, and what is beside it is cleaned up only by who holds it.
MAC_PREFIX_MADE=0  # 1: this run made the folder
mac_lock() {
    local lock="$MAC_PREFIX/install.flock"
    if mac_absent "$MAC_PREFIX"; then MAC_PREFIX_MADE=1; fi
    mac_folder "$MAC_PREFIX" && { exec 6< "$MAC_PREFIX"; } 2>> "$LOG" \
        || fail "$MAC_PREFIX could not be opened for the node, see $LOG."
    # The in-place updater locks this same directory while it can roll a swap back.
    lockf -s -t 0 6 2>> "$LOG" || fail "another installer, update, or uninstall is changing the node on this Mac. Run this again when it is done."
    mac_root touch "$lock" && mac_root chmod 0644 "$lock" \
        && { exec 8< "$lock"; } 2>> "$LOG" || fail "$MAC_PREFIX could not be made ready for the node, see $LOG. The node on this Mac is as it was."
    lockf -s -t 0 8 2>> "$LOG" || fail "another installer is changing the node on this Mac. Run this again when it is done; the node is as it was."
    # Uninstall can unlink the lock as its last step. Reject a descriptor opened before that.
    perl -e 'open(my $file, "<&=", 8) or exit 1; my @held = stat($file) or exit 1; my @there = lstat($ARGV[0]) or exit 1; exit(($held[0] == $there[0] && $held[1] == $there[1]) ? 0 : 1)' "$lock" \
        || fail "The Mac node's installer lock changed. Run this again; the node is as it was."
    mac_root sh -c '
        prefix=$1 state=$2
        live=$(readlink "$prefix/engine") || live=
        case "$live" in
            */*|engine-) live= ;;
            engine-*) ;;
            *) live= ;;
        esac
        if [ -n "$live" ] && [ ! -e "$prefix/$live" ] && [ ! -L "$prefix/$live" ] \
                && [ -d "$prefix/.$live.old" ]; then
            mv -h "$prefix/.$live.old" "$prefix/$live" || exit 1
        fi
        for stage in "$prefix/.step" "$prefix/.step."*; do
            if [ -e "$stage/engine.old" ]; then
                # Older installers staged the only engine here. Without a link naming it, retain it.
                [ -n "$live" ] && [ ! -e "$prefix/$live" ] && [ ! -L "$prefix/$live" ] \
                    && mv -h "$stage/engine.old" "$prefix/$live" || continue
            fi
            rm -rf "$stage" || exit 1
        done
        [ -d "$state/node" ] && [ ! -L "$state/node" ] || exit 0
        for stage in "$state/.step."*; do
            [ -d "$stage" ] && [ ! -L "$stage" ] || continue
            for name in model drafter; do
                [ -d "$stage/$name" ] && [ ! -L "$stage/$name" ] || continue
                [ ! -e "$state/node/$name" ] && [ ! -L "$state/node/$name" ] || continue
                mv -h "$stage/$name" "$state/node/$name" || exit 1
            done
            rmdir "$stage" 2>/dev/null || true
        done
    ' sh "$MAC_PREFIX" "$MAC_STATE" || fail "Could not recover the previous Mac node install, see $LOG."
}
mac_unlock() { exec 8<&- 6<&-; }

# The role account can change its own folders at any time, so root opens, makes and gives away nothing in
# them: that account does it itself, and could do no more there than it can anyway.
mac_role() { (cd / && sudo -n -u "$MAC_ROLE_USER" -H "$@"); }
MAC_FILE='
umask "$2"; cd "$1" || exit 1
do="$3"; path="$4"
for file in "$path" "$path.part"; do
    case "/$file/" in *//*|*/../*|*/./*) printf "%s is no path below %s\n" "$path" "$1" >&2; exit 1 ;; esac
    at=""; rest="$file/"
    while [ -n "$rest" ]; do
        at="$at${rest%%/*}"; rest="${rest#*/}"
        [ ! -L "$at" ] || { printf "%s/%s is a link; it was not followed\n" "$1" "$at" >&2; exit 1; }
        at="$at/"
    done
done
folder() { case "$path" in */*) mkdir -p "${path%/*}" ;; esac; }
case "$do" in
    size) [ ! -f "$path" ] || wc -c < "$path" | tr -d " " ;;
    read) cat "$path" ;;
    drop) rm -f "$path" ;;
    folder) folder ;;
    write) folder && printf "%s\n" "$5" > "$path" ;;
    # A part that root left can be replaced here, not continued.
    fetch) { [ ! -e "$path.part" ] || [ -w "$path.part" ] || rm -f "$path.part"; } \
        && curl -fL --retry 3 -C - -o "$path.part" "$5" ;;
    keep) [ ! -d "$path" ] && mv -f "$path.part" "$path" ;;
esac'
# Root creates the private queue only below its own state root. On reinstall the
# role checks the existing directory before root touches it, including Mac ACLs.
mac_jobs_folder() {
    local jobs="$MAC_STATE/jobs"
    if ! mac_absent "$jobs"; then
        mac_role sh -c "$MAC_SOUND" sh "$jobs" >> "$LOG" 2>&1 || return 1
    fi
    mac_root install -d -m 0700 -o "$MAC_ROLE_USER" -g "$MAC_ROLE_USER" "$jobs"
}

# mac_file <node or .config> <what> <path in it> [<text or address>]: as the role account, through no link.
mac_file() {
    local mask=027
    [ "$1" != .config ] || mask=022
    mac_role sh -c "$MAC_FILE" sh "$MAC_STATE/$1" "$mask" "${@:2}" 2>> "$LOG" < /dev/null
}
# An older release downloaded as root and gave the files away at the end, so a download that was stopped
# is root's. It changes hands in a folder that is closed to the role account, if it is all plain files of
# root's; else it goes back as it is, and the role account says what it cannot use.
mac_adopt() {
    local name step root role odd
    root="$($SUDO id -u < /dev/null)" && role="$(mac_role id -u < /dev/null)" && [ -n "$root" ] && [ -n "$role" ] || return 1
    [ "$root" != "$role" ] || return 0
    for name in model drafter; do
        [ -n "$($SUDO find "$MAC_STATE/node/$name" -prune -type d -user "$root" 2>/dev/null < /dev/null)" ] || continue
        step="$($SUDO mktemp -d "$MAC_STATE/.step.XXXXXX" 2>> "$LOG" < /dev/null)" && [ -n "$step" ] \
            && mac_root mv "$MAC_STATE/node/$name" "$step/$name" || return 1
        odd="$($SUDO find "$step/$name" \( ! -user "$root" -o ! -type d ! -type f -o -type f -links +1 \) 2>> "$LOG" < /dev/null)" \
            || odd=unread
        local adoption=0
        if [ -z "$odd" ]; then
            mac_root chown -R "$MAC_ROLE_USER:$MAC_ROLE_USER" "$step/$name" \
                && mac_root chmod -R u=rwX,g=rX,o= "$step/$name" || adoption=1
        fi
        mac_root mv -h "$step/$name" "$MAC_STATE/node/$name" && mac_root rmdir "$step" || return 1
        [ "$adoption" = 0 ] || return 1
    done
}

# What root installs was downloaded and checked in a folder that the user can change, so root takes a
# copy into a closed folder of its own, compares that with the signed sums there, and uses only that.
# The folder is this run's alone.
MAC_STEP=""
MAC_STEP_ON=0  # 1: the folder is made, and the sums in it are checked
MAC_SUMS=""
mac_step_begin() {
    MAC_STEP="$($SUDO mktemp -d "$MAC_PREFIX/.step.XXXXXX" 2>> "$LOG" < /dev/null)" && [ -n "$MAC_STEP" ] || return 1
    if [ "$RELEASE_SIGNED" = 1 ]; then
        mac_copy SHA256SUMS && mac_copy SHA256SUMS.sig \
            && printf '%s\n' "$SIGNERS" | $SUDO tee "$MAC_STEP/signers" > /dev/null 2>> "$LOG" || return 1
        if ! $SUDO sh -c 'ssh-keygen -Y verify -f "$1/signers" -I ragon-release -n ragon-release \
                -s "$1/SHA256SUMS.sig" < "$1/SHA256SUMS"' sh "$MAC_STEP" >> "$LOG" 2>&1 < /dev/null; then
            say "   ❌ SHA256SUMS changed after it was checked; nothing was taken from this download. Run this again."
            return 1
        fi
        MAC_SUMS="$($SUDO cat "$MAC_STEP/SHA256SUMS" 2>> "$LOG" < /dev/null)" || return 1
    fi
    MAC_STEP_ON=1
}
mac_step_end() {
    MAC_STEP_ON=0
    [ -n "$MAC_STEP" ] || return 0
    mac_root rm -rf "$MAC_STEP" && MAC_STEP=""
}
mac_copy() { $SUDO sh -c 'umask 077; cat "$1" > "$2"' sh "$WORK/$1" "$MAC_STEP/$1" 2>> "$LOG" < /dev/null; }
# mac_take <asset>: root's own copy of a download, in $MAC_STEP. The sum is the one in the signed list
# that root verified, and a file that this list does not name is refused. Only a release or bundle without
# a signature has no such list: there it is the sum the file was checked against (CHECKED_SUMS).
mac_take() {
    local sum sums="$CHECKED_SUMS"
    [ "$MAC_STEP_ON" = 1 ] || return 1
    [ "$RELEASE_SIGNED" = 0 ] || sums="$MAC_SUMS"
    sum="$(printf '%s\n' "$sums" \
        | awk -v file="$1" '{ f = $2; sub(/^\*/, "", f); if (f == file && !seen) { print $1; seen = 1 } }')"
    if [ -z "$sum" ]; then
        say "   ❌ $1 is not in the SHA256SUMS that root checked; it was not used."
        return 1
    fi
    mac_copy "$1" || return 1
    if [ "$(mac_sha "$MAC_STEP/$1")" != "$sum" ]; then
        mac_root rm -f "$MAC_STEP/$1"
        say "   ❌ $1 changed after it was checked; it was not used. Run this again."
        return 1
    fi
}
# mac_program <name>: the release's program, for the daemon: root-owned, and noted with its own sum.
mac_program() {
    local sum
    mac_take "$1-$TARGET.gz" \
        && $SUDO sh -c 'umask 077; gzip -dc "$1" > "$2"' sh "$MAC_STEP/$1-$TARGET.gz" "$MAC_STEP/$1" 2>> "$LOG" < /dev/null \
        && sum="$(mac_sha "$MAC_STEP/$1")" \
        && mac_note file "$sum" "$MAC_PREFIX/bin/$1" \
        && mac_root install -m 0755 -o root -g wheel "$MAC_STEP/$1" "$MAC_PREFIX/bin/$1"
}
# The label of the node's mode: the cap, and the one-conversation clause only in the slower modes.
mac_label_text() { case "$MAC_MODE" in older) echo "$MAC_OLDER_LABEL" ;; *) echo "$MAC_SLOWER_LABEL" ;; esac; }
mac_mode_label() { [ "$MAC_MODE" = standard ] || say "  ⚠️  $(mac_label_text) ($MAC_MODE)"; }
# The mode's settings for `ragon server install` (sudo passes no environment, so they go on its line;
# the service keeps them in its command line): nothing for standard with no engine setting. The
# engine settings are passed only with a value it takes, so that each stays one word.
mac_mode_env() {
    local mode="" proj="" ane=""
    case "${RAGON_METAL_PROJ:-}" in q4 | fp8) proj="RAGON_METAL_PROJ=$RAGON_METAL_PROJ" ;; esac
    case "${RAGON_METAL_ANE:-}" in 0 | 1) ane="RAGON_METAL_ANE=$RAGON_METAL_ANE" ;; esac
    case "$MAC_MODE" in
        older) mode="RAGON_MAC_MODE=older" ;;
        slower) mode="RAGON_MAC_MODE=slower" ;;
        slower-fp8) mode="RAGON_MAC_MODE=slower" proj="RAGON_METAL_PROJ=fp8" ;;
    esac
    echo $mode $proj $ane
}
# The state folder belongs to the role account (0750): this user reads its files through sudo.
mac_size() { $SUDO sh -c '[ -f "$1" ] && wc -c < "$1" | tr -d " "' sh "$1" 2>/dev/null < /dev/null || true; }
mac_sha() { $SUDO cat "$1" 2>/dev/null | sha256 /dev/stdin; }

# The model's file list: "<path under the state folder> <url> <sha256, or - when none> <bytes>" per
# line. The snapshot's own list is the Hub's (one request, its revision pinned above); the drafter
# and the sparse head are MAC_ASSETS, their sizes the servers' Content-Length.
mac_model_list() {
    local tree path url sha size
    tree="$(curl -fsSL "$MAC_HF/api/models/$MAC_MODEL_REPO/tree/$MAC_MODEL_REVISION?recursive=1")" || return 1
    printf '%s' "$tree" | /usr/bin/python3 -I -c '
import json, sys
repo, rev, hf = sys.argv[1:4]
for e in json.load(sys.stdin):
    if e.get("type") != "file" or e["path"].startswith("."):
        continue
    lfs = e.get("lfs") or {}
    print("model/%s\t%s/%s/resolve/%s/%s\t%s\t%d" % (e["path"], hf, repo, rev, e["path"], lfs.get("oid", "-"), lfs.get("size", e["size"])))
' "$MAC_MODEL_REPO" "$MAC_MODEL_REVISION" "$MAC_HF" || return 1
    while read -r path url sha; do
        [ -n "$path" ] || continue
        size="$(curl -fsSIL "$url" 2>/dev/null | awk 'tolower($1) == "content-length:" {if ($2 + 0 > 0) n = $2 + 0} END {print n + 0}')" || size=0
        if [ "${size:-0}" -le 0 ]; then  # a store that refuses HEAD: the first byte, and its Content-Range
            size="$(curl -fsSL -r 0-0 -D - -o /dev/null "$url" 2>/dev/null | tr -d '\r' | awk 'tolower($1) == "content-range:" {n = $2; sub(/.*\//, "", n)} END {print n + 0}')" || size=0
        fi
        [ "$size" -gt 0 ] || return 1
        printf '%s\t%s\t%s\t%s\n' "$path" "$url" "$sha" "$size"
    done <<< "$MAC_ASSETS"
}

# The bytes still to download: what is not on disk complete, minus what a stopped run left in .part.
mac_model_needed() {  # reads the list on stdin
    local dir="$MAC_STATE/node" path url sha size have total=0
    while IFS=$'\t' read -r path url sha size; do
        have=0
        if [ "$(mac_size "$dir/$path")" = "$size" ]; then continue; fi
        have="$(mac_size "$dir/$path.part")"; have="${have:-0}"
        [ "$have" -le "$size" ] || have=0
        total=$((total + size - have))
    done
    echo "$total"
}

# mac_model_fetch: the role account downloads what is missing into its folder, each file to .part, resumed
# where a stopped run left it, checked against its sha256 (the Hub's LFS id, the registry's) and only
# then renamed. A .part that is too big or does not match is removed, so the next run starts it again.
mac_model_fetch() {
    local dir="$MAC_STATE/node" path url sha size got have
    while IFS=$'\t' read -r path url sha size; do
        have="$(mac_file node size "$path")" || return 1
        if [ "$have" = "$size" ] && { [ "$sha" = - ] || [ "$(mac_file node read "$path" | sha256 /dev/stdin)" = "$sha" ]; }; then
            continue
        fi
        mac_note_dirs "$dir" "$(dirname "$dir/$path")" && mac_note_new data "$dir/$path.part" || return 1
        mac_file node folder "$path" || return 1
        have="$(mac_file node size "$path.part")" || return 1
        if [ -n "$have" ] && [ "$have" -gt "$size" ]; then mac_file node drop "$path.part" || return 1; fi
        say "   ↓ $path ($((size / 1048576)) MB)"
        mac_file node fetch "$path" "$url" >> "$LOG" || {
            # A .part that is already whole answers a resume with an error: it is checked below.
            [ "$(mac_file node size "$path.part")" = "$size" ] || return 1
        }
        [ "$(mac_file node size "$path.part")" = "$size" ] || { mac_file node drop "$path.part"; return 1; }
        got="$(mac_file node read "$path.part" | sha256 /dev/stdin)"
        if [ "$sha" != - ]; then
            [ "$got" = "$sha" ] || { mac_file node drop "$path.part"; echo "$path: sha256 $got, expected $sha" >> "$LOG"; return 1; }
        fi
        mac_note file "$got" "$dir/$path" || return 1
        mac_file node keep "$path" || return 1
    done
}

MAC_NODE=0
[ "$ROLE" = "node" ] && [ "$os" = "apple-darwin" ] && MAC_NODE=1
# sudo on a Mac keeps the caller's PATH, where a folder that the user can change may come first
# (Homebrew's is one): root's tools, and sudo itself, are the system's. RAGON_MAC_PATH is for the tests.
USER_PATH="$PATH"
if [ "$MAC_NODE" = 1 ]; then PATH="${RAGON_MAC_PATH:-/usr/bin:/bin:/usr/sbin:/sbin}"; export PATH; fi
if [ "$UNDO_REMOTE_LOGIN" = 1 ]; then
    [ "$MAC_NODE" = 1 ] && [ "$DRY_RUN" = 0 ] || fail "--undo-remote-login requires --role node on macOS, without --dry-run."
    mac_undo_remote_login
    exit 0
fi
if [ "$DRY_RUN" = 1 ] && [ "$MAC_NODE" = 0 ]; then
    fail "--dry-run shows what a Mac node install would check and change (--role node on macOS); there is no plan to show for a $ROLE on this machine. Nothing was installed."
fi
# A Mac node: the checks first; --dry-run only looks. Every refusal is before any change.
if [ "$MAC_NODE" = 1 ]; then
    mac_node_checks
    if [ -n "$MAC_REFUSALS" ]; then
        say ""
        fail "this Mac cannot be a Ragon node as it is: the lines with ❌ say why. Install the client here (--role client) and use a node on your network. Nothing was installed."
    fi
    if [ "$DRY_RUN" = 1 ]; then mac_plan; exit 0; fi
fi

# -- the fit check, the first step ------------------------------------------------------------
fit_json_str() { printf '%s' "$FIT_JSON" | sed -n "s/.*\"$1\": *\"\([^\"]*\)\".*/\1/p" | head -n 1; }
fit_json_num() { printf '%s' "$FIT_JSON" | sed -n "s/.*\"$1\": *\([0-9][0-9]*\)[ ,}].*/\1/p" | head -n 1; }
fit_unavailable() {
    step off "fit: not checked ($1)"
    say "ℹ️  fit: not checked ($1)"
    if [ "$ROLE" = "node" ]; then
        fail "cannot install a Ragon node without a usable fit check ($1). Nothing was installed. Use a release with a signed fit.sh, or install the client (--role client)."
    fi
}
DISK_SHORT=0   # GB of disk missing for the default model
DISK_CAPACITY=""
fit_check() {
    local FIT_JSON tier chip mem short need free use_cache=0 sentence word
    if [ "$ROLE" = node ] && [ "$MAC_NODE" = 0 ] && [ "$MODEL" = 1 ] && [ -s "$INSTALL_DIR/VERSION" ]; then
        use_cache=1
    fi
    FIT_JSON="$(RAGON_FIT_USE_CACHE=$use_cache sh "$1" --json 2>/dev/null < /dev/null)" || return 1
    case "$FIT_JSON" in '{'*'}') ;; *) return 1 ;; esac
    tier="$(fit_json_str tier)"
    case "$tier" in full|entry|client) ;; *) return 1 ;; esac
    chip="$(fit_json_str chip)"
    mem="$(fit_json_num memory_gb)"
    # fit.sh uses 0 for memory below the smallest size it reports.
    [ "$mem" != 0 ] || mem=""
    short="$(fit_json_num disk_short_gb)"
    [ "$(fit_json_num schema)" = 1 ] && [ -n "$chip" ] && [ -n "$short" ] || return 1
    case "$tier" in full) word="full node" ;; entry) word="entry node" ;; *) word="client only" ;; esac
    step done "fit: $word ($chip${mem:+, $mem GB})"
    say "🔎 fit: $word ($chip${mem:+, $mem GB})"
    if [ "$tier" = client ] && [ "$ROLE" = "node" ] && [ "$MAC_NODE" = 0 ]; then
        sentence="$(sh "$1" 2>/dev/null < /dev/null | awk '/^  Tier:/ { t = 1; next } t && NF && !s { sub(/^ +/, ""); s = $0 } END { print s }')" || sentence=""
        sentence="${sentence:-it is client only.}"
        # Only a node somebody asked for stops here; the default role becomes the client.
        [ "$ROLE_DEFAULTED" = 1 ] || fail "this machine cannot be a Ragon node: $sentence Nothing was installed. Install the client here (--role client) and use a node on your network."
        say "⚠️  Not installing the node: $sentence Installing the client."
        ROLE="client"
    fi
    if [ "$short" -gt 0 ] 2>/dev/null && [ "$MAC_NODE" = 0 ]; then
        need="$(fit_json_num disk_needed_gb)"
        free="$(fit_json_num disk_free_gb)"
        if [ -n "$need" ] && [ -n "$free" ]; then
            DISK_CAPACITY="About $need GB needed, $free GB free. "
        fi
        step off "⚠️  disk: free $short GB more before the node's model download"
        say "⚠️  The default model needs about $short GB more free disk than this machine has."
        DISK_SHORT="$short"
    fi
}

# A read-only or foreign HOME is named before anything is downloaded: the nearest folder that
# exists above each place the files go must be writable. Nothing is created here.
for dir in "$INSTALL_DIR" "$LINK_DIR"; do
    probe="$dir"
    while [ ! -e "$probe" ] && [ "$probe" != "/" ]; do probe="$(dirname "$probe")"; done
    [ -d "$probe" ] && [ -w "$probe" ] \
        || fail "cannot write to $probe, where $dir would be made (is $HOME read-only, or not yours?). Nothing was downloaded or installed; fix that, or set RAGON_INSTALL_DIR, and run this again."
done

# Required, then optional, as `ragon update` treats them. The local file index, ragon-docs,
# is built for Linux only, as is ragon-signal, Ragon over Signal's bridge. The bridge is installed and nothing more: it is off until `ragon signal setup`,
# which fetches signal-cli and its Java runtime, pinned (specs/DREAMFERENCE_RAGON_SIGNAL.md §3).
# ragon-delegate, the delegation plugin's server as a binary of its own, is Linux only too and
# linked like ragon (see the install loop below). ragon-primary-watchdog is off until its own
# `install` runs as root.
REQUIRED="ragon codex-code-mode-host"
# ragon-rescue is the update rollback's program, which `ragon update --set-up-rollback` copies to its
# fixed path. ragon-automation-run-one runs what `ragon web` starts at its time.
OPTIONAL="ragon-search ragon-fetch ragon-code ragon-automation-run-one ragon-rescue ragon-primary-watchdog ragon-name ragon-profile"
[ "$(uname -s)" = Linux ] && OPTIONAL="$OPTIONAL ragon-docs ragon-signal ragon-delegate ragon-node-monitor ragon-automations"
# Sends telemetry to the admin's own collector once an admin sets one; the node's supervisor starts it.
[ "$(uname -s)" = Darwin ] && OPTIONAL="$OPTIONAL ragon-telemetry-export"

# Where the programs go, and at each program's name, a folder would swallow the file that is put in its place.
# A person's own linked bin folder is used as it is; one that leads nowhere cannot be made.
if [ -L "$INSTALL_DIR/bin" ] && [ ! -d "$INSTALL_DIR/bin" ]; then
    fail "$INSTALL_DIR/bin is a link to a folder that is not there. Nothing was downloaded or installed; make that folder, or remove the link, and run this again."
fi
# The optional ones are looked at again below, once it is known which of them the release carries.
for name in $REQUIRED; do
    [ ! -d "$INSTALL_DIR/bin/$name" ] \
        || fail "$INSTALL_DIR/bin/$name is a folder, and a program of Ragon's goes there. Nothing was downloaded or installed; move it away, or set RAGON_INSTALL_DIR, and run this again."
done

# Two installs at once would take each other's files away, so a machine that cannot lock is told now.
if ! command -v flock > /dev/null 2>&1 && ! command -v perl > /dev/null 2>&1 && ! command -v lockf > /dev/null 2>&1; then
    fail "this machine has no program that locks a file (flock, perl or lockf), and two installs at once would damage each other. Nothing was downloaded or installed; install flock (the package util-linux) and run this again."
fi

# The lock of the client's files, which `ragon update` holds while it changes them (update.rs,
# DESTINATION_LOCK_FILE). It stays when the install is done.
CLIENT_LOCK="$INSTALL_DIR/bin/.install.lock"
if [ -L "$CLIENT_LOCK" ] || { [ -e "$CLIENT_LOCK" ] && [ ! -f "$CLIENT_LOCK" ]; }; then
    fail "$CLIENT_LOCK is not a plain file, and \`ragon update\` and this install lock it. Nothing was downloaded or installed; remove it and run this again."
fi

# Why the node's virtualenv cannot go into the folder $1; nothing when it can. Its name proves
# nothing: it is ours with the mark of a first install that stopped halfway, or as a virtualenv
# (pyvenv.cfg) that holds our package. pip's own names of a half-replaced package count too.
venv_refusal() {
    local dir="$1" real home held info
    case "$dir/" in
        */../*|*/./*) echo "it is not a full path"; return 0 ;;
        /*) ;;
        *) echo "it is not a full path"; return 0 ;;
    esac
    if [ -L "$dir" ]; then echo "it is a link"; return 0; fi
    if [ ! -e "$dir" ]; then return 0; fi
    if [ ! -d "$dir" ]; then echo "it is not a folder"; return 0; fi
    if ! real="$(cd "$dir" 2>/dev/null && pwd -P)" || ! held="$(ls -Aq "$dir" 2>/dev/null)"; then
        echo "it cannot be read"
        return 0
    fi
    home="$(cd "$HOME" 2>/dev/null && pwd -P)" || home="$HOME"
    case "$home/" in "$real"/*) real=/ ;; esac
    if [ "$real" = / ]; then echo "it is the home folder, or one above it"; return 0; fi
    if mountpoint -q "$dir" 2>/dev/null \
        || [ "$(stat -c %d "$dir" 2>/dev/null)" != "$(stat -c %d "$dir/.." 2>/dev/null)" ]; then
        echo "it is a mount point"
        return 0
    fi
    # A repair runs and removes the interpreters in `bin`: behind a link they are somebody else's.
    if [ -L "$dir/bin" ]; then echo "its bin is a link"; return 0; fi
    # install.sh writes to these two, and by them it knows the folder as its own: what is behind a link is not.
    for info in first-install-unfinished pyvenv.cfg; do
        if [ -L "$dir/$info" ]; then echo "its $info is a link"; return 0; fi
    done
    if [ -z "$held" ] || [ -f "$dir/first-install-unfinished" ]; then return 0; fi
    if [ -f "$dir/pyvenv.cfg" ] && grep -qs '^home *=' "$dir/pyvenv.cfg"; then
        for info in "$dir"/lib/python3*/site-packages/*.dist-info; do
            grep -qsix 'Name: dreamference' "$info/METADATA" || continue
            if grep -qs '"dir_info"' "$info/direct_url.json"; then
                echo "its ragon-admin is a checkout's, not the installer's"
            fi
            return 0
        done
    fi
    echo "it holds other files and is not a virtualenv install.sh made"
}

if [ "$ROLE" = "node" ] && [ "$MAC_NODE" = 0 ]; then
    while [ "$VENV_DIR" != / ] && [ "$VENV_DIR" != "${VENV_DIR%/}" ]; do VENV_DIR="${VENV_DIR%/}"; done
    refusal="$(venv_refusal "$VENV_DIR")"
    [ -z "$refusal" ] \
        || fail "cannot put the node's virtualenv in $VENV_DIR: $refusal. Nothing was downloaded or installed; set RAGON_VENV to a new or empty folder, and run this again."
fi

WORK=""
KEEPALIVE=""
MOUNTED=""
cleanup() {
    if [ -n "$MAC_STEP" ]; then mac_step_end || true; fi
    if [ -n "$MOUNTED" ]; then hdiutil detach "$MOUNTED" -force -quiet 2>/dev/null || true; fi
    if [ -n "$WORK" ]; then rm -rf "$WORK"; fi
    if [ -n "$KEEPALIVE" ]; then kill "$KEEPALIVE" 2>/dev/null || true; fi
}
trap cleanup EXIT

# A Mac client retry can reclaim a previous workspace for the same prefix. Its marker
# is written under the workspace lock before any assets arrive. The kernel drops
# the lock even after SIGKILL, once any child still using the workspace has exited.
reclaim_client_stage() (
    local stage="$1" mode
    [ -d "$stage" ] && [ ! -L "$stage" ] && [ -O "$stage" ] || return 0
    mode="$(stat -c '%a' "$stage" 2>/dev/null || stat -f '%Lp' "$stage" 2>/dev/null)" || return 0
    [ "$mode" = 700 ] || return 0
    cd -P "$stage" 2>/dev/null && { exec 5< .; } 2>/dev/null && take_lock 5 0 || return 0
    [ . -ef "$stage" ] && [ ! -L "$stage" ] && [ -f .ragon-stage ] && [ ! -L .ragon-stage ] \
        && [ "$(cat .ragon-stage 2>/dev/null)" = "$stage_key" ] || return 0
    rm -rf "$stage"
)
if [ "$os" = apple-darwin ] && [ "$ROLE" = client ]; then
    stage_key="$(printf '%s' "$INSTALL_DIR" | sha256 -)"
    stage_root="$(cd "${TMPDIR:-/tmp}" && pwd -P)"
    stage_prefix="$stage_root/ragon-client-$EUID-$stage_key"
    for stage in "$stage_prefix".*; do reclaim_client_stage "$stage" || true; done
    WORK="$(umask 077; mktemp -d "$stage_prefix.XXXXXXXX")"
    { exec 5< "$WORK"; } && take_lock 5 0 || fail "cannot lock the client install workspace."
    printf '%s\n' "$stage_key" > "$WORK/.ragon-stage"
else
    WORK="$(mktemp -d)"
fi

# -- the release -----------------------------------------------------------------------------

PUBLIC_DOWNLOAD=""
release_refused() { fail "$1, so check the connection or set GH_TOKEN and retry."; }

# Only signed sums and their endorsed key are used to form asset URLs. The release job
# publishes flat, URL-safe names (the per-target list omits the archive from SHA256SUMS).
public_asset_urls() {
    awk -v base="$PUBLIC_DOWNLOAD" '
        NF == 2 && length($1) == 64 && $1 ~ /^[[:xdigit:]]+$/ {
            name = $2; sub(/^\*/, "", name)
            if (name ~ /^[a-zA-Z0-9][a-zA-Z0-9._+-]*$/) print name "\t" base name
        }
    ' "$1"
}

if [ -n "$FROM" ]; then
    # A bundle: the asset names are the files in the folder, and "fetching" one copies it.
    TAG="bundle"
    [ -f "$FROM/VERSION" ] && TAG="$(head -n 1 "$FROM/VERSION")"
    for file in "$FROM"/*; do
        if [ -f "$file" ]; then printf '%s\t%s\n' "$(basename "$file")" "$file"; fi
    done > "$WORK/assets.tsv"
    asset_url() { awk -F'\t' -v name="$1" '$1 == name {print $2; exit}' "$WORK/assets.tsv"; }
    fetch() {  # fetch <asset name>: copies it into $WORK, or fails
        local path; path="$(asset_url "$1")"
        FETCH_ERR=missing
        [ -n "$path" ] || return 1
        cp "$path" "$WORK/$1"
    }
else
    # A token is used when GH_TOKEN or GITHUB_TOKEN is set; a logged-in gh's token only when
    # RAGON_RELEASE_REPO names another repository, a fork (the public repository needs none, and
    # a gh login carries far more access than reading a release). It is only ever sent to the API
    # root, never to a download URL the release names.
    TOKEN="${GH_TOKEN:-${GITHUB_TOKEN:-}}"
    if [ -z "$TOKEN" ] && [ "$REPO" != "$PUBLIC_REPO" ]; then
        TOKEN="$(PATH="$USER_PATH"; gh auth token 2>/dev/null || true)" # the user's own tool, with the user's rights
    fi
    auth=()
    [ -n "$TOKEN" ] && auth=(-H "Authorization: Bearer $TOKEN")

    if [ -z "$TOKEN$VERSION${RAGON_RELEASE_API:-}" ] && [ "$REPO" = "$PUBLIC_REPO" ]; then
        public_release="$PUBLIC_ORIGIN/$REPO/releases"
        status="$(curl --no-location -sS --max-time 60 -D "$WORK/latest.headers" -o /dev/null -w '%{http_code}' \
            "$public_release/latest" 2>/dev/null)" || release_refused "could not read the public release"
        case "$status" in
            301|302|303|307|308) ;;
            *) release_refused "the public release page did not redirect (HTTP $status)" ;;
        esac
        location="$(awk '
            /^HTTP\// { count = 0; value = "" }
            tolower($0) ~ /^location:[ \t]*/ {
                sub(/^[^:]*:[ \t]*/, ""); sub(/\r$/, ""); value = $0; count++
            }
            END { if (count == 1) print value }
        ' "$WORK/latest.headers")"
        tag_prefix="$public_release/tag/"
        TAG="${location#"$tag_prefix"}"
        version_piece='(0|[1-9][0-9]*)'
        if [ "$TAG" = "$location" ] || ! [[ "$TAG" =~ ^v$version_piece(\.$version_piece){2,3}$ ]]; then
            release_refused "the public release page returned an unexpected redirect"
        fi
        PUBLIC_DOWNLOAD="$public_release/download/$TAG/"
        printf '%s\t%s%s\n' SHA256SUMS "$PUBLIC_DOWNLOAD" SHA256SUMS \
            SHA256SUMS.sig "$PUBLIC_DOWNLOAD" SHA256SUMS.sig > "$WORK/assets.tsv"
    else
    if [ -n "$VERSION" ]; then
        release_url="$API/repos/$REPO/releases/tags/v${VERSION#v}"
    else
        release_url="$API/repos/$REPO/releases/latest"
    fi
    HTTP_CODE="$(curl -sSL ${auth[@]+"${auth[@]}"} -H "Accept: application/vnd.github+json" "$release_url" -o "$WORK/release.json" -w '%{http_code}' 2>"$WORK/release.err")" || HTTP_CODE="000"
    if [ "$HTTP_CODE" != "200" ]; then
        say "❌ Could not read $release_url (HTTP $HTTP_CODE)" >&2
        [ "$HTTP_CODE" != "000" ] || say "   $(tr '\n' ' ' < "$WORK/release.err")" >&2
        if { [ "$HTTP_CODE" = "403" ] || [ "$HTTP_CODE" = "429" ]; } && grep -qi 'rate limit' "$WORK/release.json" 2>/dev/null; then
            say "   GitHub's API rate limit is used up for this network. Wait a while, or set GH_TOKEN" >&2
            say "   (or GITHUB_TOKEN) to any GitHub token (a limit per account instead of per address)," >&2
            say "   and run this again." >&2
        elif [ -z "$TOKEN" ]; then
            say "   Check the network and that $REPO has a published release. If the repository is" >&2
            say "   private, set GH_TOKEN (or GITHUB_TOKEN) to a token that can read it, or log in with" >&2
            say "   \`gh auth login\`, and run this again." >&2
        else
            say "   Check that the token can read $REPO and that the release exists (drafts are not listed)." >&2
        fi
        exit 1
    fi

    # GitHub prints the answer indented or, behind some networks' proxies, compact on one line, so
    # it is first cut into one member per line (after every comma, brace and bracket) and then
    # matched with any whitespace around the colon. No jq or python is needed.
    awk '{ gsub(/[,{}[]/, "&\n"); print }' "$WORK/release.json" | tr -d '\r' > "$WORK/release.lines"

    TAG="$(awk -F'"' '/^[[:space:]]*"tag_name"[[:space:]]*:/ {print $4; exit}' "$WORK/release.lines")"
    [ -n "$TAG" ] || fail "the release at $release_url has no tag."

    # "name<TAB>download url" for every asset. Anonymous public reads prefer browser_download_url on
    # github.com so only /releases/latest uses api.github.com's 60/hr IP limit; authenticated reads
    # keep the API asset URL (where Bearer auth works for private repositories) and stand-ins
    # without browser_download_url fall back to it. Only depth 2 inside "assets" is read, skipping
    # the nested uploader object regardless of field order.
    want_browser=1
    [ -n "$TOKEN" ] && want_browser=0
    awk -F'"' -v want_browser="$want_browser" '
        function flush() {
            if (name != "" && (api_url != "" || browser_url != "")) {
                chosen = (want_browser == "1" && browser_url != "") ? browser_url : api_url
                if (chosen == "") chosen = browser_url
                print name "\t" chosen
            }
            name = ""; api_url = ""; browser_url = ""
        }
        depth == 1 && $2 == "assets" && $3 ~ /^[[:space:]]*:/ { in_assets = 1 }
        in_assets && depth == 2 && $3 ~ /^[[:space:]]*:/ {
            if ($2 == "name") name = $4
            else if ($2 == "url" && $4 ~ /\/releases\/assets\/[0-9]+/) api_url = $4
            else if ($2 == "browser_download_url") browser_url = $4
        }
        {
            line = $0
            opens = gsub(/\{/, "{", line)
            closes = gsub(/\}/, "}", line)
            if (in_assets && depth == 2 && closes > opens) flush()
            depth += opens - closes
            if (in_assets && depth == 1 && /\]/) in_assets = 0
        }
    ' "$WORK/release.lines" > "$WORK/assets.tsv"
    fi

    asset_url() { awk -F'\t' -v name="$1" '$1 == name {print $2; exit}' "$WORK/assets.tsv"; }

    fetch() {  # fetch <asset name>: downloads it into $WORK, or fails
        local url; url="$(asset_url "$1")"
        FETCH_ERR=missing
        [ -n "$url" ] || return 1
        local header=() code rc
        case "$url" in "$API"/*) header=(${auth[@]+"${auth[@]}"}) ;; esac
        # Only a real 404 means the release lacks the asset; any other failure is the download's
        # (curl 92 is a dropped HTTP/2 stream), so it is named with curl's exit code and can be retried.
        code="$(curl -fsSL ${header[@]+"${header[@]}"} -H "Accept: application/octet-stream" "$url" -o "$WORK/$1" -w '%{http_code}')" && return 0
        rc=$?
        if [ "$code" = 404 ]; then FETCH_ERR=missing; else FETCH_ERR="download failed (curl $rc), retry"; fi
        return 1
    }
fi

# -- the signature ---------------------------------------------------------------------------

# Whether a tag is SIGNED_SINCE or newer. A tag that is not a version is treated as new: a name
# nobody can read is no reason to skip the check (`ragon update` decides the same way).
signing_required() {
    awk -v tag="${1#v}" -v since="$SIGNED_SINCE" 'BEGIN {
        if (tag !~ /^[0-9]+\.[0-9]+\.[0-9]+/) exit 0
        split(tag, a, /[.+-]/); split(since, b, ".")
        for (i = 1; i <= 3; i++) { if (a[i] + 0 > b[i] + 0) exit 0; if (a[i] + 0 < b[i] + 0) exit 1 }
        exit 0
    }'
}
signers() {  # the allowed-signers lines for the keys of a public-key file on stdin
    awk 'NF && $1 !~ /^#/ { print "ragon-release " $1 " " $2 }'
}

manifest_digest() {
    awk -v file="$1" '{ f = $2; sub(/^\*/, "", f); if (f == file) { print $1; exit } }' "$WORK/SHA256SUMS"
}

RELEASE_SIGNED=0
SIGNERS=""
CHECKED_SUMS=""  # "<sha256>  <asset>" of each download that was compared with it
CHECKOUT_BUNDLE=0
SIGNATURE_NOTE=""
if [ -n "$(asset_url SHA256SUMS.sig)" ]; then
    command -v ssh-keygen >/dev/null 2>&1 || fail "ssh-keygen (OpenSSH 8.1 or newer) is needed to \
check the release's signature and was not found. On Debian and Ubuntu: sudo apt install openssh-client."
    if [ -n "$PUBLIC_DOWNLOAD" ]; then
        fetch SHA256SUMS && fetch SHA256SUMS.sig || release_refused "could not read the signed sums for $TAG"
        # Only the two fixed names are consulted here, to verify a key transition if present.
        public_asset_urls "$WORK/SHA256SUMS" | awk -F'\t' '$1 ~ /^release-key-transition[.]pub([.]sig)?$/' >> "$WORK/assets.tsv"
    else
        fetch SHA256SUMS.sig || fail "${FETCH_ERR:+$FETCH_ERR: }could not download SHA256SUMS.sig."
        fetch SHA256SUMS || fail "release $TAG has SHA256SUMS.sig but no SHA256SUMS; nothing was installed."
    fi
    SIGNERS="$(printf '%s\n' "$RELEASE_KEYS" | signers)"
    printf '%s\n' "$SIGNERS" > "$WORK/allowed_signers"
    # A key rotation: the release names the new key, signed by a key trusted here under a namespace
    # of its own (specs/DREAMFERENCE_RELEASE_SIGNING.md §5).
    if [ -n "$(asset_url release-key-transition.pub)" ]; then
        fetch release-key-transition.pub && fetch release-key-transition.pub.sig \
            || fail "release $TAG names a new release key but its endorsement could not be downloaded."
        ssh-keygen -Y verify -f "$WORK/allowed_signers" -I ragon-release -n ragon-release-key \
            -s "$WORK/release-key-transition.pub.sig" < "$WORK/release-key-transition.pub" >/dev/null 2>&1 \
            || fail "release $TAG names a new release key that no trusted key has signed; nothing was installed."
        SIGNERS="$SIGNERS
$(signers < "$WORK/release-key-transition.pub")"
        printf '%s\n' "$SIGNERS" > "$WORK/allowed_signers"
    fi
    if ! ssh-keygen -Y verify -f "$WORK/allowed_signers" -I ragon-release -n ragon-release \
        -s "$WORK/SHA256SUMS.sig" < "$WORK/SHA256SUMS" > "$WORK/verify.out" 2>&1; then
        [ -z "$PUBLIC_DOWNLOAD" ] || release_refused "the signed sums for $TAG did not pass the signature check"
        fail "release $TAG failed its signature check: SHA256SUMS is not signed by Ragon's \
release key ($(tail -n 1 "$WORK/verify.out")). Nothing was installed."
    fi
    if [ -n "$PUBLIC_DOWNLOAD" ]; then
        public_asset_urls "$WORK/SHA256SUMS" >> "$WORK/assets.tsv"
        wheel_prefix="dreamference-${TAG#v}-"
        awk -F'\t' -v prefix="$wheel_prefix" '
            index($1, "dreamference-") == 1 && $1 ~ /[.]whl$/ {
                wheels++; if (index($1, prefix) == 1) matching++
            }
            END { exit !(wheels == 1 && matching == 1) }
        ' "$WORK/assets.tsv" || release_refused "the signed sums do not name release $TAG"
    fi
    RELEASE_SIGNED=1
    SIGNATURE_NOTE="🔏 Release $TAG is signed by Ragon's release key."
elif [ -n "$FROM" ] && [ "${TAG#this-}" != "$TAG" ]; then
    # `ragon-admin node provision` bundles the build this node runs (VERSION `this-<digest>`): no
    # release job made it, so there is no release signature to check, only its checksums. A
    # bundle of a release (VERSION `vX.Y.Z`) carries that release's signature and is checked above.
    CHECKOUT_BUNDLE=1
    SIGNATURE_NOTE="⚠️  Bundle $TAG is a build copied from another node, not a release; it is checked against its checksums only."
elif [ -z "$VERSION" ] && [ -z "$FROM" ]; then
    # Asked for the latest release, an install takes whatever is marked latest: the tag of an
    # unsigned one is only a name, and an old-looking one (v0.8.9) must not bypass the signature.
    # A release from before signing is installed only when named with --version.
    fail "the latest release ($TAG) is not signed (it has no SHA256SUMS.sig); nothing was installed. \
Pass --version to install a release from before $SIGNED_SINCE on purpose."
elif signing_required "$TAG"; then
    fail "release $TAG is not signed (it has no SHA256SUMS.sig); nothing was installed. Every release \
from $SIGNED_SINCE on is signed by Ragon's release key, so an unsigned one did not come from its release job."
else
    SIGNATURE_NOTE="⚠️  Release $TAG predates signed releases ($SIGNED_SINCE); it is checked against its checksums only."
fi

# A signed release manifest or the copied checkout installer can authorize its companion.
FIT_DIGEST=""
FIT_CHECKSUM_SOURCE="SHA256SUMS"
if [ "$RELEASE_SIGNED" = 1 ]; then
    FIT_DIGEST="$(manifest_digest fit.sh)"
elif [ "$CHECKOUT_BUNDLE" = 1 ]; then
    FIT_DIGEST="$CHECKOUT_FIT_SHA256"
    FIT_CHECKSUM_SOURCE="the checkout installer"
fi
if [ -z "$FIT_DIGEST" ]; then
    fit_unavailable "release $TAG has no signed fit.sh"
elif ! fetch fit.sh; then
    fit_unavailable "could not get fit.sh"
elif [ "$(sha256 "$WORK/fit.sh")" != "$FIT_DIGEST" ]; then
    fit_unavailable "fit.sh does not match its checksum in $FIT_CHECKSUM_SOURCE"
elif ! fit_check "$WORK/fit.sh"; then
    fit_unavailable "the check gave no usable answer"
fi

# A Strix Halo node is checked before install payloads are downloaded: the kernel (the KFD fixes)
# and the memory (the model and one session must fit). Below either, the node is refused: the
# default role falls back to the client; --role node stops here.
PLATFORM=""
if [ "$ROLE" = "node" ] && ! is_gb10 && is_strix_halo; then
    PLATFORM="strix-halo"
    say "🔎 AMD Strix Halo (gfx1151) found:"
    strix_memory_facts
    STRIX_REFUSAL=""
    if ! kernel_meets_floor "$(uname -r)"; then
        STRIX_REFUSAL="kernel $(uname -r) is below the floor of a Strix Halo node (6.18.4, Ubuntu HWE 6.17.0-19 or OEM 6.14.0-1018: AMD's two KFD fixes for gfx1151)"
    elif [ "$STRIX_TIER" = "none" ]; then
        STRIX_REFUSAL="$STRIX_WHY"
    fi
    if [ -n "$STRIX_REFUSAL" ]; then
        if [ "$ROLE_DEFAULTED" = 1 ]; then
            say "⚠️  Not installing the node: $STRIX_REFUSAL. Installing the client; run this again with --role node when it is fixed."
            ROLE="client"
            PLATFORM=""
        else
            fail "this Strix Halo cannot be a Ragon node: $STRIX_REFUSAL. Use --role client."
        fi
    fi
fi
if [ "$ROLE" = "node" ] && [ "$MAC_NODE" = 0 ] && [ "$PLATFORM" != "strix-halo" ] && ! is_gb10; then
    say "⚠️  This machine is not a GB10. The node's model recipes and host-safety checks are written"
    say "   for one; installing the node anyway because --role node was given."
fi

# A terminal to ask on: standard input, or the one the script runs in when it was piped into bash.
have_terminal() { [ -t 0 ] || { [ -r /dev/tty ] && (exec < /dev/tty) 2>/dev/null; }; }

# -- first machine, or one more (FRONTDOOR R2) -------------------------------------------------

# The words of contracts/install-question.json, which the other installers show too (a test compares them).
ASK_QUESTION="Is this the first Ragon machine here?"
ASK_FIRST="First machine"
ASK_FIRST_NOTE="it runs the model and keeps the accounts"
ASK_JOIN="Add to my cluster"
ASK_JOIN_NOTE="it works for a primary you already have"
ASK_CHOOSE="Choose 1 or 2 [1]: "
GROW_NOTE="Add another machine to go faster"
# The Mac's: it works alone or for a primary, and has no nodes of its own yet (FRONTDOOR OP25).
ASK_ALONE_NOTE="It works alone for now: it can be added to a cluster, but it cannot have nodes yet."

# What a machine that is to be the primary is told, and one that joins is not (FRONTDOOR 2.1.1).
FIRST_ADVICE="The first node is the primary until an administrator moves it. Choose a machine connected by cable that stays on."

INSTALL_KIND="first"   # first, or join: a node of a primary that is already there
UNFINISHED=""          # a file that is there while the first install of a node on Linux is unfinished
KIND_ANSWERED=0        # 1: somebody answered the question
NEW_MACHINE=0          # 1: Ragon was not set up here before, and nobody else is setting it up
PAIRED=0               # 1: the machine is a node of the primary it was to join; 2: all but its certificate
GOING_ON=""            # what a run says that goes on with an earlier "Add to my cluster"
NODE_CONFIG="$HOME/.config/dreamference"
# There from the answer "Add to my cluster" until this machine is paired, or is the first one after all.
JOINING="$NODE_CONFIG/joins-cluster"

# A paired Mac has no role in that file: it keeps its primary's key (ragon-rs/remote-node/src/primary_pin.rs).
has_role() {
    grep -Eq '"(auth|primary)": *"' "$NODE_CONFIG/node-advertise.json" 2>/dev/null \
        || { [ "$MAC_NODE" = 1 ] && [ -e "$NODE_CONFIG/primary-jwt.pub.pem" ]; }
}
# The installed daemon keeps that key in its own state folder (ragon-rs/remote-node/src/node_account.rs),
# closed to the person here: only root can say whether it is there. For use once root was asked for.
mac_daemon_pinned() {
    [ "$MAC_NODE" = 1 ] \
        && $SUDO test -e "$MAC_STATE/node/.config/dreamference/primary-jwt.pub.pem" < /dev/null 2>/dev/null
}
# As NodeSettings.unpaired(): the setting stays in the file after pairing, where a role overrides it.
waits_for_primary() {
    grep -q '"unpaired": *true' "$NODE_CONFIG/node-advertise.json" 2>/dev/null && ! has_role
}
joins_cluster() {
    INSTALL_KIND="join"
    { mkdir -p "$NODE_CONFIG" && : > "$JOINING"; } 2>/dev/null || true
}

# Prints what the kernel says of this machine now: "wifi" when the route in use is over Wi-Fi, "battery" when
# it runs on its battery. Reads files only, for at most two seconds: a battery's driver may never answer.
network_and_power() {
    timeout -k 1 2 bash -s -- "${RAGON_NET_ROUTE:-/proc/net/route}" "${RAGON_NET_CLASS:-/sys/class/net}" \
        "${RAGON_POWER_SUPPLY:-/sys/class/power_supply}" 2>/dev/null <<'LOOK' || true
# The default route that is up (flag 0001), refuses nothing (0200) and has the lowest metric.
device="$(awk '$2 == "00000000" && $8 == "00000000" && $4 ~ /[13579BDF]$/ && $4 !~ /[2367ABEF]..$/ &&
    (name == "" || $7 + 0 < metric) { name = $1; metric = $7 + 0 } END { print name }' "$1")"
wifi=""; battery=""; mains=""
if [ -n "$device" ] && { [ -e "$2/$device/phy80211" ] || [ -e "$2/$device/wireless" ]; }; then wifi=wifi; fi
for supply in "$3"/*; do
    # Not the battery of a mouse or a keyboard.
    if [ "$(cat "$supply/scope")" = Device ]; then continue; fi
    case "$(cat "$supply/type"):$(cat "$supply/online"):$(cat "$supply/status")" in
        Mains:1:*|USB:1:*)     mains=1 ;;
        Battery:*:Discharging) battery=battery ;;
    esac
done
if [ -n "$mains" ]; then battery=""; fi
echo $wifi $battery
LOOK
}
# Advice only: it asks nothing and decides nothing.
advise_first_machine() {
    say "💡 $FIRST_ADVICE"
    case "$(network_and_power)" in
        "wifi battery") say "   This machine is on Wi-Fi and on battery." ;;
        wifi)           say "   This machine is on Wi-Fi." ;;
        battery)        say "   This machine is on battery." ;;
    esac
}

# Sets both. A machine with a node id was set up before: it stays what it is, and one still waiting
# for its primary goes on waiting. `node push` and provisioning pair it themselves.
ask_install_kind() {
    local answer first_note="$ASK_FIRST_NOTE" undo="to be asked again"
    if [ "$MAC_NODE" = 1 ]; then first_note="$ASK_ALONE_NOTE"; undo="to leave it a machine that works alone"; fi
    if [ -e "$JOINING" ]; then
        # The request records a first-machine answer before returning to remove the marker.
        if has_role || { [ -s "$NODE_CONFIG/node-id" ] &&
            grep -Eq '"unpaired":[[:space:]]*false([[:space:],}]|$)' "$NODE_CONFIG/node-advertise.json" 2>/dev/null; }; then
            rm -f "$JOINING"
        fi
    fi
    if [ -e "$JOINING" ] && [ "${RAGON_JOINS_CLUSTER:-0}" != 1 ]; then
        INSTALL_KIND="join"
        KIND_ANSWERED=1
        NEW_MACHINE=1
        GOING_ON="Going on with \"$ASK_JOIN\", as answered before ($undo: rm $JOINING)."
        # A Mac may have been paired since: only root can see that, so mac_settle_join says it.
        [ "$MAC_NODE" = 1 ] || say "$GOING_ON"
        return 0
    fi
    # A Mac's node lives outside the home folder: its engine says that it was set up before.
    if [ "$MAC_NODE" = 1 ]; then
        if [ -e "$MAC_PREFIX/engine" ]; then return 0; fi
    elif [ -s "$NODE_CONFIG/node-id" ]; then
        if waits_for_primary; then INSTALL_KIND="join"; fi
        return 0
    fi
    if [ "${RAGON_JOINS_CLUSTER:-0}" = 1 ] || [ "$HOST_SETUP" = 0 ]; then return 0; fi
    NEW_MACHINE=1
    # A regular output file would hide the question. Keep asking when piped through tee.
    [ ! -f /dev/stdout ] || return 0
    have_terminal || return 0
    say "❓ $ASK_QUESTION"
    say "   1. $ASK_FIRST: $first_note"
    say "   2. $ASK_JOIN: $ASK_JOIN_NOTE"
    while :; do
        printf '   %s' "$ASK_CHOOSE"
        answer=""
        if [ -t 0 ]; then read -r answer || return 0; else read -r answer < /dev/tty || return 0; fi
        case "$answer" in
            ""|1) KIND_ANSWERED=1; return 0 ;;
            2) KIND_ANSWERED=1; joins_cluster; return 0 ;;
        esac
    done
}
if [ "$ROLE" = "node" ]; then ask_install_kind; fi
# Only a machine that downloads the model now needs the disk for it now.
if [ "$DISK_SHORT" -gt 0 ] && [ "$ROLE" = "node" ] && [ "$MODEL" = 1 ] && [ "$INSTALL_KIND" = first ]; then
    disk_recovery="Nothing was installed."
    if [ -s "$INSTALL_DIR/VERSION" ]; then
        disk_recovery="The installed release is untouched. Run 'ragon-admin server start' to restart its model server."
    fi
    fail "${DISK_CAPACITY}free at least $DISK_SHORT GB and run this again, or pass --no-model to install the node without the model. $disk_recovery"
fi
# After the answer, which may be to join, and before anything is changed.
if [ "$NEW_MACHINE" = 1 ] && [ "$MAC_NODE" = 0 ] && [ "$INSTALL_KIND" = first ]; then advise_first_machine; fi

# -- root, asked for once --------------------------------------------------------------------

USER_NAME="$(id -un)"
# Every root command of the node goes through "$SUDO": nothing as root, `sudo -n` otherwise, so
# that nothing after this point can stop to ask for a password.
SUDO=""
NODE_ROOT=0
if [ "$ROLE" = "node" ] && { [ "$HOST_SETUP" = 1 ] || [ "$MAC_NODE" = 1 ]; }; then
    NODE_ROOT=1
    if [ "$MAC_NODE" = 1 ]; then
        say "🔑 One sudo, now, for everything a Mac node changes outside your home folder: the engine in"
        say "   $MAC_PREFIX, the account $MAC_ROLE_USER, $MAC_STATE, the model and the node daemon."
        say "   Over SSH it asks on this terminal."
    fi
    if [ "$(id -u)" != 0 ]; then
        command -v sudo >/dev/null 2>&1 || fail "a node install changes the machine as root (host \
settings, the docker group, lingering) and sudo was not found. Run it as root, or install sudo."
        if sudo -n true 2>/dev/null; then
            :
        elif have_terminal; then
            if [ "$MAC_NODE" = 0 ]; then
                say "🔑 A node install changes the machine outside your home folder (host settings, the docker"
                say "   group, lingering, advertising, system updates), so it needs sudo. Your password is"
                if [ "$INSTALL_KIND" = join ]; then
                    say "   asked for once, now; after the update question below, you only choose the primary."
                else
                    say "   asked for once, now; nothing else is asked after the update question below."
                fi
            fi
            if [ -t 0 ]; then sudo -v; else sudo -v < /dev/tty; fi \
                || fail "sudo did not accept the password; nothing was changed."
        else
            fail "a node install needs root, sudo wants a password, and there is no terminal to ask \
on, so nothing was installed (this is what \`curl … | bash\` over a plain ssh does). Download the script \
and run it in a terminal, where sudo can ask once: \`curl -fsSL -o install.sh \
https://github.com/$REPO/releases/latest/download/install.sh && bash install.sh\` (over ssh: \`ssh -t\`)."
        fi
        SUDO="sudo -n"
        # sudo forgets the password after 15 minutes, and the model download takes longer.
        ( while kill -0 "$$" 2>/dev/null; do sudo -n -v 2>/dev/null || true; sleep 50; done ) >/dev/null 2>&1 &
        KEEPALIVE=$!
    fi
fi
if [ "$MAC_NODE" = 1 ]; then
    mkdir -p "$LOG_DIR"
    why="$(mac_sound "$MAC_PREFIX/bin" "$MAC_STATE" "$MAC_LIBRARY/Application Support/Ragon")" \
        || fail "a node's programs run as root, so they go only where nobody but root can change a folder on the way: $why. Make it root's (\`sudo chown root:wheel\`, \`sudo chmod go-w\`; \`ls -lde\` shows an access list) and run this again. Nothing was installed."
fi

# "Add to my cluster" of an earlier run on a Mac: done with when the Mac was paired since.
mac_settle_join() {
    [ -n "$GOING_ON" ] || return 0
    if mac_daemon_pinned; then
        PAIRED=1
        rm -f "$JOINING"
        say "This Mac was added to the cluster."
    else
        say "$GOING_ON"
    fi
}
if [ "$MAC_NODE" = 1 ]; then mac_settle_join; fi

# -- system updates, asked about once ----------------------------------------------------------

# Package upgrades as `apt-get full-upgrade` would install them: its simulation leaves out what apt
# holds back on its own (Ubuntu's phased updates), which `apt list --upgradable` would count.
UPGRADES=""          # every package
NVIDIA_UPGRADES=""   # NVIDIA's (DGX, CUDA, the driver, the kernels built for it)
FIRMWARE=""          # one "device: from -> to" per line
INSTALL_UPDATES=0
APT_CHECK_FAILED=0
FW_CHECK_FAILED=0
if [ "$NODE_ROOT" = 1 ] && command -v apt-get >/dev/null 2>&1; then
    say "🔎 Checking for system updates (apt, firmware) ..."
    $SUDO apt-get -o DPkg::Lock::Timeout=300 -qq update > "$WORK/apt-update.log" 2>&1 \
        || say "⚠️  apt-get update failed (see below); the list of updates may be out of date. $(tail -n 1 "$WORK/apt-update.log")"
    if apt-get -s -o Debug::NoLocking=1 full-upgrade < /dev/null > "$WORK/apt-simulation" 2> "$WORK/apt-simulation.log"; then
        awk '/^Inst / {print}' "$WORK/apt-simulation" > "$WORK/upgrades"
        UPGRADES="$(awk '{print $2}' "$WORK/upgrades" | paste -sd ' ' -)"
        NVIDIA_UPGRADES="$(awk 'tolower($0) ~ /nvidia|dgx|cuda/ {print $2}' "$WORK/upgrades" | paste -sd ' ' -)"
    else
        APT_CHECK_FAILED=1
        say "⚠️  Could not determine package updates (apt-get -s full-upgrade failed)."
        cat "$WORK/apt-simulation.log" >&2
        step failed "package update check: run \`apt-get -s full-upgrade\` for the diagnostic"
    fi
    if command -v fwupdmgr >/dev/null 2>&1; then
        $SUDO fwupdmgr refresh --force > /dev/null 2>&1 < /dev/null || true
        # fwupdmgr prints its JSON pretty, one key a line: a device's keys at depth 3, a release's
        # at 5. Exit 2 means nothing to update.
        if fwupdmgr get-updates --json --no-unreported-check < /dev/null > "$WORK/firmware.json" 2> "$WORK/firmware-query.log"; then
            FIRMWARE="$(awk '
                function value(line) { sub(/^[^:]*: *"/, "", line); sub(/".*$/, "", line); return line }
                /"Name" *:/ && depth == 3 { name = value($0); current = "" }
                /"Version" *:/ && depth == 3 { current = value($0) }
                /"Version" *:/ && depth == 5 && name != "" && !(name in seen) {
                    seen[name] = 1; print name ": " (current == "" ? "?" : current) " -> " value($0)
                }
                { line = $0; depth += gsub(/[{[]/, "", line) - gsub(/[]}]/, "", line) }
            ' "$WORK/firmware.json")"
        elif [ "$?" -ne 2 ]; then
            FW_CHECK_FAILED=1
            say "⚠️  Could not determine firmware updates (fwupdmgr get-updates failed)."
            cat "$WORK/firmware.json" "$WORK/firmware-query.log" >&2
            step failed "firmware update check: run \`fwupdmgr get-updates\` for the diagnostic"
        fi
    fi
    COUNT="$(printf '%s' "$UPGRADES" | wc -w | tr -d ' ')"
    FW_COUNT="$(printf '%s' "$FIRMWARE" | grep -c . || true)"
    if [ "$COUNT" -gt 0 ] || [ "$FW_COUNT" -gt 0 ]; then
        if [ "$APT_CHECK_FAILED" = 1 ]; then
            say "📦 System updates available: $FW_COUNT firmware update(s); package updates unknown."
        elif [ "$FW_CHECK_FAILED" = 1 ]; then
            say "📦 System updates available: $COUNT package(s); firmware updates unknown."
        else
            say "📦 System updates available: $COUNT package(s), $FW_COUNT firmware update(s)."
        fi
        if [ -n "$NVIDIA_UPGRADES" ]; then say "   NVIDIA (DGX, CUDA, driver): $NVIDIA_UPGRADES"; fi
        if [ "$FW_COUNT" -gt 0 ]; then printf '%s\n' "$FIRMWARE" | sed 's/^/   firmware: /'; fi
        if [ -f /dev/stdout ]; then
            say "   System updates skipped because output goes to a file."
        elif have_terminal; then
            printf '❓ Install them after Ragon (a reboot is needed afterwards; this script never reboots)? [y/N] '
            answer=""
            if [ -t 0 ]; then read -r answer || true; else read -r answer < /dev/tty || true; fi
            case "$answer" in y|Y|yes|Yes|YES) INSTALL_UPDATES=1 ;; esac
        fi
    elif [ "$APT_CHECK_FAILED" = 0 ] && [ "$FW_CHECK_FAILED" = 0 ]; then
        say "✅ No system updates."
    fi
fi

say "🐧 Ragon $TAG for $TARGET, role: $ROLE"

SUMS="ragon-$TARGET.sha256sums"
if ! fetch "$SUMS"; then
    [ "$FETCH_ERR" = missing ] || fail "$SUMS: $FETCH_ERR"
    fail "release $TAG has no binaries for $TARGET (no $SUMS). Published targets: $(awk -F'\t' '/sha256sums/ {sub(/^ragon-/, "", $1); sub(/\.sha256sums$/, "", $1); printf "%s ", $1}' "$WORK/assets.tsv")"
fi

# The per-target sums file ties each binary checked below to the verified signature.
if [ "$RELEASE_SIGNED" = 1 ]; then
    wanted="$(manifest_digest "$SUMS")"
    [ -n "$wanted" ] || fail "SHA256SUMS has no checksum for $SUMS; nothing was installed."
    [ "$(sha256 "$WORK/$SUMS")" = "$wanted" ] \
        || fail "$SUMS does not match its checksum in SHA256SUMS; nothing was installed."
    if [ -n "$PUBLIC_DOWNLOAD" ]; then public_asset_urls "$WORK/$SUMS" >> "$WORK/assets.tsv"; fi
fi
say "$SIGNATURE_NOTE"

# The advisor's engine program, for a DGX Spark node only: nothing else can run it. It goes with the
# release's `ragon`: a release without it takes an older one away below.
ADVISOR=""
[ "$ROLE" = node ] && is_gb10 && ADVISOR="ragon-glm53-pair"
INSTALLED=""
for name in $REQUIRED $OPTIONAL $ADVISOR; do
    asset="$name-$TARGET.gz"
    wanted="$(awk -v file="$asset" '{ f = $2; sub(/^\*/, "", f); if (f == file) { print $1; exit } }' "$WORK/$SUMS")"
    signed_wanted=""
    if [ "$RELEASE_SIGNED" = 1 ]; then
        signed_wanted="$(manifest_digest "$asset")"
    fi
    if ! fetch "$asset"; then
        [ "$FETCH_ERR" = missing ] || fail "$asset: $FETCH_ERR"
        case " $REQUIRED " in *" $name "*) fail "release $TAG is missing $asset." ;; esac
        case "$name" in
            ragon-automation-run-one|ragon-automations|ragon-node-monitor|ragon-glm53-pair)
                if [ -n "$wanted" ] || [ -n "$signed_wanted" ]; then
                    fail "release $TAG is missing $asset listed in ${wanted:+$SUMS}${wanted:-SHA256SUMS}; nothing was installed."
                fi
                ;;
        esac
        continue
    fi
    [ -n "$wanted" ] || fail "$SUMS has no checksum for $asset; nothing was installed."
    [ "$(sha256 "$WORK/$asset")" = "$wanted" ] \
        || fail "$asset does not match its checksum in $SUMS; nothing was installed."
    if [ -n "$signed_wanted" ] && [ "$signed_wanted" != "$wanted" ]; then
        fail "$asset has mismatched checksums between $SUMS and SHA256SUMS; nothing was installed."
    fi
    CHECKED_SUMS="$CHECKED_SUMS
$wanted  $asset"
    gzip -dc "$WORK/$asset" > "$WORK/$name" \
        || fail "$asset could not be unpacked; nothing was installed."
    INSTALLED="$INSTALLED $name"
done

# The Mac node's engine: one tarball per release (or bundle), ragon-engine-macos-arm64-<version>,
# listed in SHA256SUMS. It is checked here with everything else, before anything is placed; one the
# sums do not list, or that does not match them, or whose members are not all relative paths inside
# it, stops the install. The model's file list and the free space are checked here too.
ENGINE=""
MODEL_LIST=""
if [ "$MAC_NODE" = 1 ]; then
    engine="$(awk -F'\t' '$1 ~ /^ragon-engine-macos-arm64-.*[.]tar[.]gz$/ {print $1; exit}' "$WORK/assets.tsv")"
    [ -n "$engine" ] || fail "release $TAG carries no Mac engine (ragon-engine-macos-arm64-<version>.tar.gz), so it cannot make a Mac node. Nothing was installed."
    { [ -f "$WORK/SHA256SUMS" ] || fetch SHA256SUMS; } \
        || fail "release $TAG has no SHA256SUMS to check $engine against. Nothing was installed."
    wanted="$(awk -v file="$engine" '{ f = $2; sub(/^\*/, "", f); if (f == file) { print $1; exit } }' "$WORK/SHA256SUMS")"
    [ -n "$wanted" ] || fail "SHA256SUMS has no checksum for $engine. Nothing was installed."
    say "📦 Downloading the engine ($engine) ..."
    fetch "$engine" || fail "${FETCH_ERR:+$FETCH_ERR: }could not download $engine. Nothing was installed."
    [ "$(sha256 "$WORK/$engine")" = "$wanted" ] \
        || fail "$engine does not match its checksum in SHA256SUMS. Nothing was installed."
    tar -tzf "$WORK/$engine" > "$WORK/engine.list" 2>/dev/null \
        || fail "$engine is not a readable tarball. Nothing was installed."
    if grep -Eq '^/|(^|/)\.\.(/|$)' "$WORK/engine.list"; then
        fail "$engine has a member outside its own folder ($(grep -Em 1 '^/|(^|/)\.\.(/|$)' "$WORK/engine.list")). Nothing was installed."
    fi
    # The listing goes to a file first: under pipefail, `tar | grep -q` is a race, because grep -q
    # leaves at the first link and tar's SIGPIPE then fails the pipeline, so a big tarball with a
    # link in it would pass this check.
    tar -tvzf "$WORK/$engine" > "$WORK/engine.verbose.list" 2>/dev/null \
        || fail "$engine is not a readable tarball. Nothing was installed."
    if grep -Eq '^[lh]' "$WORK/engine.verbose.list"; then
        fail "$engine has a link member, which an engine tarball never has. Nothing was installed."
    fi
    ENGINE="$engine"
    CHECKED_SUMS="$CHECKED_SUMS
$wanted  $engine"
    if [ "$MODEL" = 1 ]; then
        say "🔎 Listing the model ($MAC_MODEL_REPO) ..."
        # Kept here and in no file: root downloads what it names, to where it says.
        MODEL_LIST="$(mac_model_list)" || fail "could not list the model's files ($MAC_MODEL_REPO at $MAC_MODEL_REVISION from $MAC_HF, and the drafter's release). Nothing was installed."
        need="$(printf '%s\n' "$MODEL_LIST" | mac_model_needed)"
        space_dir="$MAC_STATE"
        while [ ! -d "$space_dir" ] && [ "$space_dir" != "/" ]; do space_dir="$(dirname "$space_dir")"; done
        free="$(df -k "$space_dir" | awk 'NR == 2 {print $4 * 1024}')"
        case "$free$need" in *[!0-9]*|"") fail "could not read the free disk space. Nothing was installed." ;; esac
        if [ "$free" -lt $((need + MAC_MODEL_MARGIN_GB * 1073741824)) ]; then
            fail "the model needs $(( (need + 1073741823) / 1073741824 )) GB more disk and $MAC_MODEL_MARGIN_GB GB to spare, and this Mac has $((free / 1073741824)) GB free. Free the space and run this again, or pass --no-model. Nothing was installed."
        fi
        say "   ✅ the model needs $(( (need + 1073741823) / 1073741824 )) GB; $((free / 1073741824)) GB are free"
    fi
fi

# The desktop app on a Mac: the release's dmg for this Mac (mac-preview.yml names it
# Ragon-<version>-<arm64|x64>[-preview].dmg), checked against the release-wide SHA256SUMS,
# which the signature above covers, before anything is placed. A release without one (a Mac build
# is optional in release.yml) installs the terminal agent alone. curl sets no quarantine mark, so
# neither the dmg nor the app copied out of it meets Gatekeeper's first-launch dialog.
APP_DMG=""
if [ "$APP" = 1 ] && [ "$os" = "apple-darwin" ]; then
    case "$arch" in aarch64) app_arch="arm64" ;; *) app_arch="x64" ;; esac
    dmg="$(awk -F'\t' -v pattern="^Ragon-.*-$app_arch(-preview)?[.]dmg\$" '$1 ~ pattern {print $1; exit}' "$WORK/assets.tsv")"
    if [ -z "$dmg" ]; then
        say "ℹ️  Release $TAG carries no desktop app for this Mac; installing the terminal agent only."
    elif ! { [ -f "$WORK/SHA256SUMS" ] || fetch SHA256SUMS; }; then
        say "⚠️  Release $TAG has no SHA256SUMS to check $dmg against; the desktop app is left out."
    else
        wanted="$(awk -v file="$dmg" '{ f = $2; sub(/^\*/, "", f); if (f == file) { print $1; exit } }' "$WORK/SHA256SUMS")"
        [ -n "$wanted" ] || fail "SHA256SUMS has no checksum for $dmg; nothing was installed."
        say "📦 Downloading the desktop app ($dmg) ..."
        fetch "$dmg" || fail "${FETCH_ERR:+$FETCH_ERR: }could not download $dmg; nothing was installed."
        [ "$(sha256 "$WORK/$dmg")" = "$wanted" ] \
            || fail "$dmg does not match its checksum in SHA256SUMS; nothing was installed."
        APP_DMG="$dmg"
    fi
fi

# The desktop app on Linux: the release's .deb for this machine (release-build.yml's desktop job
# publishes ragon_<version>_<arm64|amd64>.deb), downloaded and checked here, before anything is
# placed; it is unpacked below.
APP_DEB=""
if [ "$APP" = 1 ] && [ "$os" = "unknown-linux-gnu" ]; then
    case "$arch" in aarch64) deb_arch="arm64" ;; *) deb_arch="amd64" ;; esac
    deb="$(awk -F'\t' -v pattern="^ragon_.*_$deb_arch[.]deb\$" '$1 ~ pattern {print $1; exit}' "$WORK/assets.tsv")"
    if [ -z "$deb" ]; then
        say "ℹ️  Release $TAG carries no desktop app for this machine ($(uname -m)); installing the terminal agent only."
        step off "desktop app: release $TAG has none for $(uname -m)"
    elif ! command -v dpkg-deb >/dev/null 2>&1; then
        say "⚠️  The desktop app is a .deb and this machine has no dpkg-deb to unpack it; it was not installed."
        step failed "desktop app: dpkg-deb is missing (a Debian-family system has it); run this script again"
    elif ! { [ -f "$WORK/SHA256SUMS" ] || fetch SHA256SUMS; }; then
        say "⚠️  Release $TAG has no SHA256SUMS to check $deb against; the desktop app is left out."
        step failed "desktop app: no SHA256SUMS to check $deb against"
    else
        wanted="$(awk -v file="$deb" '{ f = $2; sub(/^\*/, "", f); if (f == file) { print $1; exit } }' "$WORK/SHA256SUMS")"
        [ -n "$wanted" ] || fail "SHA256SUMS has no checksum for $deb; nothing was installed."
        say "📦 Downloading the desktop app ($deb) ..."
        fetch "$deb" || fail "${FETCH_ERR:+$FETCH_ERR: }could not download $deb; nothing was installed."
        [ "$(sha256 "$WORK/$deb")" = "$wanted" ] \
            || fail "$deb does not match its checksum in SHA256SUMS; nothing was installed."
        APP_DEB="$deb"
    fi
fi

# The pinned plugin mirror (S26, V18): plugins-mirror.tar.zst, checked against the signed
# SHA256SUMS before anything is placed, and installed at $INSTALL_DIR/plugins-mirror.tar.zst so
# the primary serves it offline. Earlier releases without one install normally.
PLUGIN_MIRROR=""
MIRROR_ASSET="plugins-mirror.tar.zst"
mirror_listed=""
if [ -f "$WORK/SHA256SUMS" ]; then
    mirror_listed="$(manifest_digest "$MIRROR_ASSET")"
fi
if [ -n "$mirror_listed" ] && [ -z "$(asset_url "$MIRROR_ASSET")" ]; then
    fail "SHA256SUMS lists $MIRROR_ASSET, but release $TAG does not carry it; nothing was installed."
fi
if [ -n "$(asset_url "$MIRROR_ASSET")" ]; then
    if ! { [ -f "$WORK/SHA256SUMS" ] || fetch SHA256SUMS; }; then
        say "⚠️  Release $TAG has no SHA256SUMS to check $MIRROR_ASSET against; the plugin mirror is left out."
    else
        wanted="$(manifest_digest "$MIRROR_ASSET")"
        [ -n "$wanted" ] || fail "SHA256SUMS has no checksum for $MIRROR_ASSET; nothing was installed."
        say "📦 Downloading the plugin mirror ($MIRROR_ASSET) ..."
        fetch "$MIRROR_ASSET" || fail "${FETCH_ERR:+$FETCH_ERR: }could not download $MIRROR_ASSET; nothing was installed."
        [ "$(sha256 "$WORK/$MIRROR_ASSET")" = "$wanted" ] \
            || fail "$MIRROR_ASSET does not match its checksum in SHA256SUMS; nothing was installed."
        PLUGIN_MIRROR="$MIRROR_ASSET"
    fi
fi

# A folder at the name of a program that is about to be placed would swallow it. One at the name of a
# program this release does not carry is left alone.
for name in $INSTALLED; do
    [ ! -d "$INSTALL_DIR/bin/$name" ] \
        || fail "$INSTALL_DIR/bin/$name is a folder, and a program of Ragon's goes there. Nothing was installed; move it away, or set RAGON_INSTALL_DIR, and run this again."
done

if [ "$ROLE" = "node" ] && [ "$MAC_NODE" = 0 ]; then
    wheel="$(awk -F'\t' '$1 ~ /^dreamference-.*\.whl$/ {print $1; exit}' "$WORK/assets.tsv")"
    [ -n "$wheel" ] || fail "release $TAG has no Python wheel, so the node cannot be installed from it."
    fetch "$wheel" || fail "${FETCH_ERR:+$FETCH_ERR: }could not download $wheel."
    # The wheel is checked like the binaries, against the release-wide SHA256SUMS (signed, and
    # already checked above); a release without one is said rather than skipped silently.
    if [ -f "$WORK/SHA256SUMS" ] || fetch SHA256SUMS; then
        wanted="$(awk -v file="$wheel" '{ f = $2; sub(/^\*/, "", f); if (f == file) { print $1; exit } }' "$WORK/SHA256SUMS")"
        [ -n "$wanted" ] || fail "SHA256SUMS has no checksum for $wheel; nothing was installed."
        [ "$(sha256 "$WORK/$wheel")" = "$wanted" ] \
            || fail "$wheel does not match its checksum in SHA256SUMS; nothing was installed."
    else
        say "⚠️  Release $TAG has no SHA256SUMS, so $wheel is installed without a checksum check."
    fi
fi

# An existing Spark can keep serving while this release is fetched. Keep the private
# staging folder for --from when the operator needs to stop the server before the swap.
if [ "$ROLE" = node ] && [ "$MAC_NODE" = 0 ] && [ "$MODEL" = 1 ] \
    && [ -s "$INSTALL_DIR/VERSION" ] && is_gb10 \
    && [ -n "$($SUDO docker ps --filter 'name=^/dreamference-vllm-' --format '{{.Names}}' 2>/dev/null)" ]; then
    if [ -n "$FROM" ]; then
        [ -f "${BASH_SOURCE[0]:-}" ] \
            || fail "run the installer from a saved script with --from to use the verified files."
        printf -v resume '%q ' bash "${BASH_SOURCE[0]}" "${INSTALL_ARGS[@]}"
    else
        if [ -f "${BASH_SOURCE[0]:-}" ]; then
            cp -- "${BASH_SOURCE[0]}" "$WORK/resume-install.sh"
        else
            installer_digest=""
            if [ "$RELEASE_SIGNED" = 1 ]; then installer_digest="$(manifest_digest install.sh)"; fi
            [ -n "$installer_digest" ] && fetch install.sh \
                && [ "$(sha256 "$WORK/install.sh")" = "$installer_digest" ] \
                || fail "could not stage the signed installer for resume; leave the server running and retry from a saved copy of install.sh."
            mv -- "$WORK/install.sh" "$WORK/resume-install.sh"
        fi
        printf '%s\n' "$TAG" > "$WORK/VERSION"
        printf -v resume '%q ' bash "$WORK/resume-install.sh" "${INSTALL_ARGS[@]}" --from "$WORK"
        WORK=""
    fi
    say "The release files are checked and the model server is still running; stop it with:"
    say '  ragon-admin server stop'
    say "Then continue with the checked files:"
    say "  $resume"
    exit 1
fi

# Everything is checked before anything is placed. Each file is renamed over the old one, so a
# running session keeps its binary and a new one never sees a half-written file.
mkdir -p "$INSTALL_DIR/bin" "$LINK_DIR"
# Nobody else changes the programs, the install record or VERSION meanwhile: with two at work the record could
# lose lines, or VERSION name a release whose programs are not there. A new lock is this user's alone.
umask_before="$(umask)"
umask 077
{ exec 7<> "$CLIENT_LOCK"; } 2>> "$WORK/lock.log" \
    || fail "cannot open $CLIENT_LOCK, which an install or \`ragon update\` of another user may have left. Nothing was installed; remove it and run this again."
umask "$umask_before"
locked=0
take_lock 7 0 || locked=$?
if [ "$locked" = 1 ]; then
    say "⏳ Waiting up to 30 seconds for another install or \`ragon update\` in $INSTALL_DIR ..."
    locked=0
    take_lock 7 30 || locked=$?
fi
case "$locked" in
    0) ;;
    1) fail "another install or \`ragon update\` is at work in $INSTALL_DIR. Nothing was installed; run this again when it is done." ;;
    *) fail "cannot lock $CLIENT_LOCK: this machine has no flock, or that file system takes no lock. Nothing was installed." ;;
esac
link() {  # link <target> <name>: ~/.local/bin/<name> -> target, never over a real file
    if [ -e "$LINK_DIR/$2" ] && [ ! -L "$LINK_DIR/$2" ]; then
        say "⚠️  $LINK_DIR/$2 exists and is not a link; leaving it. Run $1 directly."
        return
    fi
    ln -sfn "$1" "$LINK_DIR/$2"
}
# The client's install record, by which `ragon uninstall` knows its files from another program's in the
# same folder (ragon-rs/src/install_record.rs); `ragon update` adds to it. Written before the files are
# placed, with the lines of earlier runs, so a run cut short leaves nothing unnamed.
CLIENT_RECORD="$INSTALL_DIR/ragon-install-record"
# `VERSION` says what was installed, for `node provision`'s state probe and drift report. A link there, or
# anything else that is no plain file, is not this install's: `ragon update` leaves it too.
printf '%s\n' "$TAG" > "$WORK/VERSION"
OWN_VERSION=1
if [ -L "$INSTALL_DIR/VERSION" ] || { [ -e "$INSTALL_DIR/VERSION" ] && [ ! -f "$INSTALL_DIR/VERSION" ]; }; then
    OWN_VERSION=0
    kind="not a file"
    if [ -L "$INSTALL_DIR/VERSION" ]; then kind="a link"; fi
    say "⚠️  $INSTALL_DIR/VERSION is $kind; it stays as it is and will not name this version."
fi
if { [ -e "$CLIENT_RECORD" ] || [ -L "$CLIENT_RECORD" ]; } && ! is_record "$CLIENT_RECORD"; then
    say "⚠️  $CLIENT_RECORD is not an install record of this version's; it stays as it is, and \`ragon uninstall\` will not remove this install."
else
    {
        record_lines "$CLIENT_RECORD"
        for name in $INSTALLED; do printf 'file\t%s\tbin/%s\n' "$(sha256 "$WORK/$name")" "$name"; done
        if [ "$OWN_VERSION" = 1 ]; then printf 'file\t%s\tVERSION\n' "$(sha256 "$WORK/VERSION")"; fi
    } > "$WORK/install-record"
    record_put "$CLIENT_RECORD" < "$WORK/install-record"
fi
case " $INSTALLED " in
    *" ${ADVISOR:-ragon} "*) ;;
    *)
        rm -f "$INSTALL_DIR/bin/$ADVISOR"
        say "ℹ️  Release $TAG carries no $ADVISOR: the advisor is not available on this node."
        ;;
esac
ACCOUNT_WEB_BEFORE_SWAP=
for name in $INSTALLED; do
    # What a stopped run left at this name goes, and so does a link: neither is written through.
    rm -f "$INSTALL_DIR/bin/.$name.new"
    install -m 0755 "$WORK/$name" "$INSTALL_DIR/bin/.$name.new"
    if [ "$os" = unknown-linux-gnu ] && [ "$ROLE" = node ] && [ "$name" = ragon ] \
        && [ -f "$INSTALL_DIR/bin/ragon" ] && ! cmp -s "$WORK/ragon" "$INSTALL_DIR/bin/ragon"; then
        # The account services use a different user, so their /proc/PID/exe cannot be read here.
        # Use the same clock as systemd and only name units that started before this sample.
        ACCOUNT_WEB_BEFORE_SWAP="$(python3 -I -c 'import time; print(time.monotonic_ns() // 1000)' 2>/dev/null)" || ACCOUNT_WEB_BEFORE_SWAP=
    fi
    mv -f "$INSTALL_DIR/bin/.$name.new" "$INSTALL_DIR/bin/$name"
    # Codex looks for its Code Mode host beside its own executable, so that one needs no link,
    # and `ragon signal` and the automations scheduler find their sibling binaries there too.
    # Setup takes the advisor's program from this folder, never from the PATH.
    # `ragon-delegate` is linked: the delegation plugin runs it, and must not depend on which `ragon` is installed.
    case "$name" in ragon-rescue|ragon-primary-watchdog|ragon-telemetry-export|ragon-name|ragon-profile|ragon-automation-run-one|ragon-automations|codex-code-mode-host|ragon-signal|ragon-glm53-pair) ;; *) link "$INSTALL_DIR/bin/$name" "$name" ;; esac
done
if [ -n "$PLUGIN_MIRROR" ]; then
    rm -f "$INSTALL_DIR/.$PLUGIN_MIRROR.new"
    install -m 0644 "$WORK/$PLUGIN_MIRROR" "$INSTALL_DIR/.$PLUGIN_MIRROR.new"
    mv -f "$INSTALL_DIR/.$PLUGIN_MIRROR.new" "$INSTALL_DIR/$PLUGIN_MIRROR"
fi
# A pinned Mac client install chooses the signed release's set of programs. Drop optional
# programs it omits only when the current install record still matches their bytes.
if [ "$os" = apple-darwin ] && [ "$ROLE" = client ] && [ -n "$VERSION" ] && [ -z "$FROM" ] \
    && [ "$RELEASE_SIGNED" = 1 ] && [ ! -s "$NODE_CONFIG/node-id" ] \
    && [ ! "$INSTALL_DIR/bin" -ef "$MAC_PREFIX/bin" ] && is_record "$CLIENT_RECORD"; then
    for name in $OPTIONAL; do
        case " $INSTALLED " in *" $name "*) continue ;; esac
        [ -z "$(manifest_digest "$name-$TARGET.gz")" ] || continue
        old="$INSTALL_DIR/bin/$name"
        [ -f "$old" ] && [ ! -L "$old" ] || continue
        wanted="$(record_lines "$CLIENT_RECORD" | awk -F '\t' -v path="bin/$name" '
            NF == 3 && $3 == path { kind = $1; digest = $2 }
            END { if (kind == "file") print digest }
        ')"
        [ -n "$wanted" ] && [ "$(sha256 "$old")" = "$wanted" ] || continue
        if [ -L "$LINK_DIR/$name" ] && [ "$(readlink "$LINK_DIR/$name")" = "$old" ]; then
            rm -f "$LINK_DIR/$name"
        fi
        rm -f "$old"
    done
fi
finish_client_install() {
    if [ "$OWN_VERSION" = 1 ]; then record_put "$INSTALL_DIR/VERSION" < "$WORK/VERSION"; fi
    exec 7>&-
    # An Admin update that could not be undone holds up the next one; every program is new now.
    rm -f "$HOME/.local/share/dreamference/admin/update-pending.json"
}
if [ "$ROLE" != "node" ] || [ "$MAC_NODE" != 0 ]; then
    finish_client_install
fi
say "✅ Installed$INSTALLED in $INSTALL_DIR/bin"
step done "Ragon $TAG installed:$INSTALLED"
if [ "$os" = apple-darwin ] && [ "$ROLE" = client ]; then
    say 'If a Ragon web server is still running, run `ragon web stop`, then `ragon web start` with its original options.'
    say 'If the standalone automations agent is running, run `launchctl kickstart -k "gui/$(id -u)/ai.dreamference.ragon-automations"`.'
fi

# Linux: the primary's CA (pinned at `ragon login`) goes into the system store, replacing an older
# one, so an unmodified Codex's `--remote` trusts it as on macOS and Windows (A11; `ragon uninstall`
# takes it out). Only once a primary is pinned, and never by asking for a password here (the
# `sudo -n true` gate: sudo reads the terminal, not stdin). Before the first sign-in, the summary
# names the command to run after it; `ragon login` says so again when it pins the CA.
if [ "$os" = "unknown-linux-gnu" ] && [ -x "$INSTALL_DIR/bin/ragon" ]; then
    trust_later="primary's CA: after \`ragon login\`, run \`ragon node remote trust-ca\` (sudo)"
    if [ ! -f "${CODEX_HOME:-$HOME/.ragon}/primary.json" ]; then
        say "ℹ️  After ragon login, run: ragon node remote trust-ca (asks for sudo), so an unmodified Codex trusts your primary"
        step available "$trust_later"
    elif [ "$(id -u)" = 0 ] || sudo -n true 2>/dev/null; then
        if trust="$("$INSTALL_DIR/bin/ragon" node remote trust-ca < /dev/null 2>&1)"; then
            say "${trust##*$'\n'}"
            step done "primary's CA: ${trust##*$'\n'}"
        elif [ "$?" = 3 ]; then
            # 3: signed in, but no CA pinned for the primary yet; nothing was done.
            say "ℹ️  ${trust##*$'\n'}"
            step available "$trust_later"
        else
            say "⚠️  The primary's CA is not in the system store: ${trust##*$'\n'}"
            step failed "primary's CA: run \`ragon node remote trust-ca\`"
        fi
    else
        say "ℹ️  To let an unmodified Codex trust your primary, run: ragon node remote trust-ca (asks for sudo)"
        step available "primary's CA: \`ragon node remote trust-ca\` puts it in the system store (sudo)"
    fi
fi

# Detect this user's running processes by their executable's location.
desktop_app_running() {
    local target executable entry plist paths
    local pids=()
    target="$(cd -P -- "$1" 2>/dev/null && pwd -P)" || return 1
    if [ "$os" = "apple-darwin" ]; then
        plist="$(ps -x -o pid=)" || return 0
        while read -r entry; do
            [ -z "$entry" ] || pids+=("$entry")
        done <<< "$plist"
        # proc_pidpath gives the executable path even when the process changed argv[0].
        paths="$(osascript -l JavaScript - "${pids[@]}" <<'JS'
ObjC.import('Foundation')
ObjC.bindFunction('proc_pidpath', ['int', ['int', 'void *', 'unsigned int']])
function run(pids) {
    var paths = []
    for (var i = 0; i < pids.length; i++) {
        var buffer = $.NSMutableData.dataWithLength(4096)
        var length = $.proc_pidpath(Number(pids[i]), buffer.mutableBytes, 4096)
        if (length <= 0) continue
        buffer.setLength(length)
        var path = ObjC.unwrap($.NSString.alloc.initWithDataEncoding(buffer, $.NSUTF8StringEncoding))
        if (path) paths.push(path)
    }
    return paths.join('\n')
}
JS
        )" || return 0
        while IFS= read -r executable; do
            case "$executable" in "$target/"*) return 0 ;; esac
        done <<< "$paths"
    else
        for entry in /proc/[0-9]*; do
            [ -O "$entry" ] || continue
            executable="$(readlink "$entry/exe" 2>/dev/null)" || continue
            case "$executable" in "$target/"*) return 0 ;; esac
        done
    fi
    return 1
}

defer_desktop_app() {
    local message="Desktop app update deferred. Close Ragon and rerun the installer."
    if [ "$ROLE" = "node" ]; then step deferred "$message"; else say "$message"; fi
}

# Restore the only app before preparing its replacement. A failed rename leaves it available
# immediately or in the backup for the next run to restore.
restore_app() {
    [ -e "$1" ] || [ -L "$1" ] || [ ! -e "$2" ] || mv "$2" "$1"
}
swap_app() {
    local live="$1" staged="$2" backup="$3"
    rm -rf "$backup" || return 1
    if [ -e "$live" ] || [ -L "$live" ]; then mv "$live" "$backup" || return 1; fi
    if ! mv "$staged" "$live"; then
        restore_app "$live" "$backup"
        return 1
    fi
    rm -rf "$backup"
}

# The app goes where a copy already is, else into /Applications when this user may write there
# (an administrator of the Mac may), else ~/Applications, which needs no one's permission. It is
# copied out of the mounted dmg under a hidden name and renamed over the old one, so a failure
# leaves the previous app in place.
if [ -n "$APP_DMG" ]; then
    if [ -z "$APP_DIR" ]; then
        for candidate in /Applications "$HOME/Applications"; do
            if { [ -d "$candidate/Ragon.app" ] || [ -d "$candidate/.Ragon.app.old" ]; } \
                && [ -w "$candidate" ]; then APP_DIR="$candidate"; break; fi
        done
    fi
    if [ -z "$APP_DIR" ]; then
        if [ -d /Applications ] && [ -w /Applications ]; then APP_DIR="/Applications"; else APP_DIR="$HOME/Applications"; fi
    fi
    APP_PATH="$APP_DIR/Ragon.app"
fi
if [ -n "$APP_DMG" ] && desktop_app_running "$APP_PATH/Contents"; then
    defer_desktop_app
elif [ -n "$APP_DMG" ]; then
    # A dmg that somehow carries the mark would pass it on to everything mounted from it.
    xattr -d com.apple.quarantine "$WORK/$APP_DMG" 2>/dev/null || true
    mkdir -p "$WORK/dmg" "$APP_DIR"
    rm -rf "$APP_DIR/.Ragon.app.new"
    if ! restore_app "$APP_PATH" "$APP_DIR/.Ragon.app.old" 2>> "$WORK/app.log"; then
        step failed "desktop app: could not restore $APP_DIR/.Ragon.app.old; run this script again"
    elif ! hdiutil attach "$WORK/$APP_DMG" -nobrowse -readonly -noverify -noautoopen -quiet -mountpoint "$WORK/dmg" >> "$WORK/app.log" 2>&1; then
        say "⚠️  Could not open $APP_DMG ($(tail -n 1 "$WORK/app.log")); the desktop app was not installed."
        step failed "desktop app: $APP_DMG did not mount; run this script again"
    else
        MOUNTED="$WORK/dmg"
        if [ -d "$WORK/dmg/Ragon.app" ] && ditto "$WORK/dmg/Ragon.app" "$APP_DIR/.Ragon.app.new" >> "$WORK/app.log" 2>&1; then
            hdiutil detach "$WORK/dmg" -quiet >> "$WORK/app.log" 2>&1 || hdiutil detach "$WORK/dmg" -force -quiet 2>/dev/null || true
            MOUNTED=""
            if swap_app "$APP_PATH" "$APP_DIR/.Ragon.app.new" "$APP_DIR/.Ragon.app.old" 2>> "$WORK/app.log"; then
                xattr -dr com.apple.quarantine "$APP_PATH" 2>/dev/null || true
                # What `ragon update` reads to update the app too (update.rs, APP_RECORD).
                printf 'path=%s\nversion=%s\n' "$APP_PATH" "$TAG" | record_put "$INSTALL_DIR/desktop-app"
                say "✅ Installed the desktop app: $APP_PATH (open it from Launchpad or Spotlight)"
                step done "desktop app installed: $APP_PATH"
            else
                step failed "desktop app: could not put $APP_PATH in place; run this script again"
            fi
        else
            rm -rf "$APP_DIR/.Ragon.app.new"
            say "⚠️  Could not copy Ragon.app out of $APP_DMG; the desktop app was not installed."
            step failed "desktop app: could not copy it out of $APP_DMG; run this script again"
        fi
    fi
elif [ "$APP" = 0 ] && [ "$os" = "apple-darwin" ]; then
    step off "desktop app: --no-app"
fi

# -- the desktop app on Linux -----------------------------------------------------------------

# The release's .deb (release-build.yml's desktop job; published as ragon_<version>_<arm64|amd64>.deb,
# a tilde in the version written as a dot) is unpacked for this user alone, so no password is asked:
# the app goes to $INSTALL_DIR/app, `ragon-app` is linked into ~/.local/bin beside `ragon`, and a
# launcher entry and icon go to the XDG user folders. `ragon update` updates it with the client
# (update.rs, the record $INSTALL_DIR/desktop-app). The only step that needs root is the AppArmor
# profile Ubuntu 24.04+ wants before Chromium may create its sandbox; it is run when sudo needs no
# password, and otherwise the one command is printed (`ragon app` also starts an unprofiled app
# with a setuid helper another browser installed, when there is one).
if [ "$os" = "unknown-linux-gnu" ]; then
    if [ "$APP" = 0 ]; then
        step off "desktop app: --no-app"
    else
        if [ -n "$APP_DEB" ] && desktop_app_running "$INSTALL_DIR/app"; then
            defer_desktop_app
        elif [ -n "$APP_DEB" ]; then
            APP_PATH="$INSTALL_DIR/app"
            rm -rf "$WORK/deb" "$INSTALL_DIR/.app.new"
            mkdir -p "$WORK/deb"
            if restore_app "$APP_PATH" "$INSTALL_DIR/.app.old" 2>> "$WORK/app.log" \
                    && dpkg-deb -x "$WORK/$APP_DEB" "$WORK/deb" >> "$WORK/app.log" 2>&1 \
                    && [ -x "$WORK/deb/usr/lib/ragon/Ragon" ] \
                    && mv "$WORK/deb/usr/lib/ragon" "$INSTALL_DIR/.app.new" 2>> "$WORK/app.log" \
                    && swap_app "$APP_PATH" "$INSTALL_DIR/.app.new" "$INSTALL_DIR/.app.old" 2>> "$WORK/app.log"; then
                ln -sfn "$APP_PATH/Ragon" "$LINK_DIR/.ragon-app.new" && mv -f "$LINK_DIR/.ragon-app.new" "$LINK_DIR/ragon-app"
                # The launcher entry and icon of this user (ragon-admin desktop run writes the same two).
                data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
                mkdir -p "$data_home/applications" "$data_home/icons/hicolor/256x256/apps"
                for icon in "$WORK/deb/usr/share/icons/hicolor/256x256/apps/"*.png "$WORK/deb/usr/share/icons/hicolor/"*/apps/*.png "$WORK/deb/usr/share/pixmaps/"*.png; do
                    [ -f "$icon" ] && { cp "$icon" "$data_home/icons/hicolor/256x256/apps/ragon-app.png"; break; }
                done
                printf '[Desktop Entry]\nType=Application\nName=Ragon\nComment=Ragon: Ask and Work\nExec="%s" %%U\nIcon=ragon-app\nTerminal=false\nCategories=Development;\nStartupWMClass=Ragon\nMimeType=x-scheme-handler/ragon;\n' \
                    "$APP_PATH/Ragon" > "$data_home/applications/ragon-app.desktop"
                # What `ragon update` reads to update the app too (update.rs, APP_RECORD).
                printf 'path=%s\nversion=%s\n' "$APP_PATH" "$TAG" | record_put "$INSTALL_DIR/desktop-app"
                say "✅ Installed the desktop app: $APP_PATH (open it with \`ragon-app\` or \`ragon app\`, or from the application menu)"
                step done "desktop app installed: $APP_PATH ($TAG)"
                # The app's own check, which needs no screen: it answers when the binary and the libraries it
                # links (the .deb's Depends are not installed by unpacking) are all there. --no-sandbox is
                # for this one call, which only prints and exits: Chromium refuses to start at all on
                # Ubuntu's restricted user namespace before the profile below exists, and that is
                # reported on its own, not as a broken install.
                if app_version="$("$APP_PATH/Ragon" --version --no-sandbox 2>>"$WORK/app.log" < /dev/null)"; then
                    say "   ragon-app --version: $(printf '%s' "$app_version" | head -n 1)"
                else
                    APP_PROBE_FAILED=1
                    missing="$(ldd "$APP_PATH/Ragon" 2>/dev/null | awk '/not found/ {printf "%s ", $1}' || true)"
                    say "⚠️  The app did not answer \`ragon-app --version\`${missing:+; libraries missing: $missing(install the packages that provide them)}."
                    if (umask 077; mkdir -p "$LOG_DIR" && cat "$WORK/app.log" >> "$LOG"); then
                        app_diagnostic="Log: $LOG"
                    else
                        cat "$WORK/app.log" >&2
                        app_diagnostic="See the diagnostic above"
                    fi
                    step failed "desktop app: it does not start here${missing:+ (missing $missing)}. $app_diagnostic"
                fi
                if [ -z "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]; then
                    say "   This session has no screen: the app is in place and opens from a desktop session. --no-app leaves it out."
                fi
                # Ubuntu 24.04+ lets a program create the user namespace Chromium's sandbox needs only
                # under an AppArmor profile; the script beside the binary writes it, with root.
                if [ "$(cat "${RAGON_USERNS_SYSCTL:-/proc/sys/kernel/apparmor_restrict_unprivileged_userns}" 2>/dev/null)" = 1 ]; then
                    if [ "$(id -u)" = 0 ] || { command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; }; then
                        if "$APP_PATH/install-sandbox-profile.sh" >> "$WORK/app.log" 2>&1 < /dev/null; then
                            say "   Wrote the AppArmor profile the app's sandbox needs (/etc/apparmor.d/ragon-unpacked)."
                        else
                            say "⚠️  Could not write the AppArmor profile; run $APP_PATH/install-sandbox-profile.sh once (it asks for sudo)."
                            step failed "desktop app: sandbox profile not written; run $APP_PATH/install-sandbox-profile.sh"
                        fi
                    else
                        say "ℹ️  Ubuntu restricts the user namespace the app's sandbox needs, and writing its AppArmor profile takes root."
                        say "   Run once, at a terminal where sudo can ask: $APP_PATH/install-sandbox-profile.sh"
                        step available "desktop app: run $APP_PATH/install-sandbox-profile.sh once (sudo) before the first start"
                    fi
                fi
            else
                rm -rf "$INSTALL_DIR/.app.new"
                say "⚠️  Could not unpack $APP_DEB ($(tail -n 1 "$WORK/app.log" 2>/dev/null)); the desktop app was not installed."
                step failed "desktop app: could not unpack $APP_DEB; run this script again"
            fi
        fi
    fi
fi

# -- the node --------------------------------------------------------------------------------

if [ "$ROLE" = "node" ] && [ "$MAC_NODE" = 0 ]; then
    command -v python3 >/dev/null 2>&1 || fail "the node needs python3 (3.11 or newer) and it was not found."
    command -v docker >/dev/null 2>&1 \
        || say "⚠️  docker was not found. The model server runs in Docker; install it before \`ragon-admin server start\`."

    # Whether the virtualenv's own python and pip run: a python3 the system replaced, or an install
    # killed while pip was put in, leaves a folder that only looks like one.
    venv_whole() {
        [ -x "$VENV_DIR/bin/python" ] && "$VENV_DIR/bin/python" -m pip --version > /dev/null 2>&1 < /dev/null
    }
    # Whether this system's python3 can make a virtualenv, tried in this run's own folder: one that
    # cannot never touches $VENV_DIR, so nothing has to be taken away from there again.
    venv_works() {
        rm -rf "$WORK/venv.try"
        python3 -m venv "$WORK/venv.try" >> "$WORK/venv.log" 2>&1 || return 1
        rm -rf "$WORK/venv.try"
    }
    # `python3 -m venv` in a new folder or our own. It keeps a `bin/python` that is there, and then
    # fails on one that cannot put pip in (gone, or an interpreter without ensurepip), so the
    # interpreter's own names go first: python, python3 and python3.<number>, nothing else that starts
    # so. What a failure leaves stays: the next run makes it whole.
    make_venv() {
        local name
        for name in "$VENV_DIR"/bin/python "$VENV_DIR"/bin/python3 "$VENV_DIR"/bin/python3.[0-9]*; do
            case "${name##*/python}" in 3.*[!0-9]*) continue ;; esac
            if [ -L "$name" ] || [ -f "$name" ]; then rm -f "$name"; fi
        done
        python3 -m venv "$VENV_DIR" >> "$WORK/venv.log" 2>&1
    }
    # The downloads took a while: whose folder it is comes before anything in it runs, and again under
    # the lock below.
    venv_still_ours() {
        refusal="$(venv_refusal "$VENV_DIR")"
        [ -z "$refusal" ] \
            || fail "cannot put the node's virtualenv in $VENV_DIR: $refusal. Nothing was put there; set RAGON_VENV to a new or empty folder, and run this again."
    }
    venv_still_ours
    if ! venv_whole; then
        say "🐍 Creating $VENV_DIR ..."
        if ! venv_works; then
            # DGX OS ships python3 without venv's ensurepip (python3-venv): measured on a fresh
            # GX10. It is installed here rather than left as a next step.
            if [ "$NODE_ROOT" = 0 ] && [ "$(id -u)" != 0 ]; then
                sudo -n true 2>/dev/null && SUDO="sudo -n" \
                    || fail "python3 could not create a virtualenv: install python3-venv (sudo apt install python3-venv), then run this again."
            fi
            say "🐍 Installing python3-venv, which this system's python3 lacks ..."
            $SUDO env DEBIAN_FRONTEND=noninteractive apt-get -o DPkg::Lock::Timeout=600 install -y python3-venv \
                >> "$WORK/venv.log" 2>&1 < /dev/null \
                || fail "could not install python3-venv: $(tail -n 2 "$WORK/venv.log" | tr '\n' ' ')"
            venv_works \
                || fail "python3 could not create a virtualenv even with python3-venv: $(tail -n 2 "$WORK/venv.log" | tr '\n' ' ')"
            step done "python3-venv installed (this system's python3 lacked it)"
        fi
    fi
    # One install at a time in the folder, held on the folder itself until pip is done; and what it
    # holds is looked at again.
    mkdir -p "$VENV_DIR" 2>> "$WORK/venv.log" && { exec 6< "$VENV_DIR"; } 2>> "$WORK/venv.log" \
        || fail "cannot make or read $VENV_DIR: $(tail -n 1 "$WORK/venv.log")"
    locked=0
    take_lock 6 0 || locked=$?
    case "$locked" in
        0) ;;
        1) fail "another install is at work in $VENV_DIR. Run this again when it is done." ;;
        *) fail "cannot lock $VENV_DIR: its file system takes no lock. Nothing was put there; set RAGON_VENV to a folder on a local disk and run this again." ;;
    esac
    venv_still_ours
    existing_admin=0
    if [ -x "$VENV_DIR/bin/ragon-admin" ]; then
        existing_admin=1
    fi
    # An install of this release that stopped halfway leaves `ragon-admin` too, but no earlier set-up.
    UNFINISHED="$VENV_DIR/first-install-unfinished"
    set_up_before="$existing_admin"
    if [ -e "$UNFINISHED" ]; then set_up_before=0; fi
    # The mark comes first, so that a folder left by a killed install is known as ours by the next.
    if [ "$existing_admin" = 0 ]; then : > "$UNFINISHED"; fi
    if ! venv_whole; then
        make_venv \
            || fail "python3 could not create a virtualenv in $VENV_DIR: $(tail -n 2 "$WORK/venv.log" | tr '\n' ' ')"
    fi
    say "📦 Installing ragon-admin and what it depends on (about 6 GB with PyTorch; a few minutes) ..."
    pip_index=()
    if [ -n "$FROM" ] && [ -d "$FROM/wheelhouse" ]; then
        # Every dependency is in the bundle: no package index is asked.
        pip_index=(--no-index --find-links "$FROM/wheelhouse")
    else
        "$VENV_DIR/bin/python" -m pip install --quiet --upgrade pip
    fi
    "$VENV_DIR/bin/python" -m pip install --quiet --upgrade ${pip_index[@]+"${pip_index[@]}"} "$WORK/$wheel"
    # pip keeps an installed version it is given again, and a bundle of a checkout (node provision)
    # carries the release's version number: the wheel itself is put in place, its dependencies not.
    "$VENV_DIR/bin/python" -m pip install --quiet --force-reinstall --no-deps ${pip_index[@]+"${pip_index[@]}"} "$WORK/$wheel"
    exec 6<&-
    link "$VENV_DIR/bin/ragon-admin" ragon-admin
    # Provision retries while VERSION still names the previous complete node release.
    finish_client_install
    say "✅ Installed ragon-admin $TAG in $VENV_DIR"
    step done "ragon-admin $TAG installed in $VENV_DIR"

    # From here on a closed reader or a dropped ssh session does not stop the install halfway: the
    # rest runs to its summary (the long part is logged to a file anyway).
    trap '' HUP PIPE
    mkdir -p "$LOG_DIR"
    say "📝 The long part (model download, server start, system updates) is logged to $LOG"

    # Every `ragon-admin` here has no terminal on its standard input, so none of them can ask a
    # question (the sandbox check of every run asks one at a terminal).
    admin() { "$VENV_DIR/bin/ragon-admin" "$@" < /dev/null; }

    if [ "$existing_admin" = 1 ]; then
        # A node updated from 0.9.9.2: the bridges bound there hold keys the accounts service
        # (0.9.10.1 and later) refuses; each gets a new one (nothing to do on any other node).
        if ! admin node user rekey-bridges; then
            say "⚠️  Some chat bridges are not finished (see the ❌ lines above). One that kept a binding key the accounts service refuses is retried by \`ragon-admin node user rekey-bridges\`; one whose unit did not start again needs the \`sudo systemctl start\` its line names."
        fi
    fi

    if [ "$NODE_ROOT" = 1 ]; then
        # The settings a model load is refused without, applied: each command is printed first,
        # and runs with `sudo -n` on the password given above.
        say ""
        if admin host setup --yes; then
            step done "host settings applied (swap, sysctls, earlyoom, sysstat, bubblewrap, Wi-Fi power saving off)"
        else
            step failed "host settings: \`ragon-admin host check\` lists what is left, \`ragon-admin host setup\` applies it"
        fi

        # Docker without sudo, which NVIDIA's first-boot wizard does not set up.
        if ! getent group docker > /dev/null 2>&1; then
            if [ "$PLATFORM" = "strix-halo" ]; then
                step failed "docker group: there is none, so Docker is not installed; install Docker, then run this again"
            else
                step failed "docker group: there is none, so Docker is not installed (DGX OS ships it); install Docker and the NVIDIA Container Toolkit, then run this again"
            fi
        elif id -nG "$USER_NAME" | tr ' ' '\n' | grep -qx docker; then
            step done "docker group: $USER_NAME is in it"
        elif $SUDO usermod -aG docker "$USER_NAME" < /dev/null; then
            # Only the model's steps reach Docker, through `sg docker` (with_docker below).
            meanwhile=""
            if [ "$MODEL" = 1 ]; then meanwhile="; this script used \`sg docker\` meanwhile"; fi
            step done "docker group: $USER_NAME added (your next login has it$meanwhile)"
        else
            step failed "docker group: \`sudo usermod -aG docker $USER_NAME\` failed"
        fi

        # A Strix Halo's GPU is reached through /dev/kfd and /dev/dri/renderD*, which the groups
        # video and render own; Docker passes both devices to the model server.
        if [ "$PLATFORM" = "strix-halo" ]; then
            dev_dir="${RAGON_DEV_DIR:-/dev}"
            if [ -e "$dev_dir/kfd" ]; then
                step done "GPU device: $dev_dir/kfd present"
            else
                step failed "GPU device: $dev_dir/kfd is missing (the amdgpu driver is not loaded; check \`dmesg | grep amdgpu\`, the kernel and its firmware)"
            fi
            if ls "$dev_dir"/dri/renderD* > /dev/null 2>&1; then
                step done "GPU device: a render node ($dev_dir/dri/renderD*) is present"
            else
                step failed "GPU device: no $dev_dir/dri/renderD* (the amdgpu driver is not loaded)"
            fi
            for gpu_group in video render; do
                if ! getent group "$gpu_group" > /dev/null 2>&1; then
                    step failed "$gpu_group group: there is none on this system; create it (\`sudo groupadd $gpu_group\`), then run this again"
                elif id -nG "$USER_NAME" | tr ' ' '\n' | grep -qx "$gpu_group"; then
                    step done "$gpu_group group: $USER_NAME is in it"
                elif $SUDO usermod -aG "$gpu_group" "$USER_NAME" < /dev/null; then
                    step done "$gpu_group group: $USER_NAME added (your next login has it)"
                else
                    step failed "$gpu_group group: \`sudo usermod -aG $gpu_group $USER_NAME\` failed"
                fi
            done
        fi

        # Lingering: without it the user's systemd stops at logout, and with it every job sent
        # from another node and every Night Shift task.
        if [ -e "$LINGER_DIR/$USER_NAME" ]; then
            step done "lingering is on (jobs and Night Shift outlive a logout)"
        elif $SUDO loginctl enable-linger "$USER_NAME" < /dev/null; then
            step done "lingering turned on (jobs and Night Shift outlive a logout)"
        else
            step failed "lingering: \`sudo loginctl enable-linger $USER_NAME\` failed"
        fi
    else
        step off "host settings, docker group and lingering: --no-host-setup (\`sudo ragon-admin node prepare\` applies them)"
    fi

    # A machine with the node half is a node: its id is written now, so `ragon` here uses this
    # machine's own model server and never looks for another one on the network
    # (specs/DREAMFERENCE_RAGON_NODE.md §6.1, §9).
    admin node id > /dev/null || true
    if admin certificates schedule; then
        step done "node certificates checked daily and at boot"
    else
        step todo "no daily certificate renewal. Run \`ragon-admin certificates renew\` as the node user."
    fi
    # A machine that was set up before: the one with the accounts is the primary, one that follows a
    # primary works as before and opens no door (4), any other is a primary with no nodes (R56, R57).
    # One that joins or waits for its primary was set up by this release: nothing to take over.
    upgraded=0 role=0
    if [ "$set_up_before" = 1 ] && [ "${RAGON_JOINS_CLUSTER:-0}" != 1 ] && [ "$INSTALL_KIND" != join ]; then
        upgraded=1
        admin node upgrade || role=$?
    fi

    # The door: the web page, sign-in and the models at https://ragon.local (port 443, which only
    # root can open: a system socket, handed to a service of this user). What the command prints is
    # shown only when it fails: a single machine shows nothing of a cluster (FRONTDOOR R3).
    install_door() {
        local code=0
        admin node door --install --yes "$@" > "$WORK/door.log" 2>&1 || code=$?
        cat "$WORK/door.log" >> "$LOG"
        [ "$code" = 0 ] || cat "$WORK/door.log"
        return "$code"
    }
    open_door() {
        local door=0 joins="${RAGON_JOINS_CLUSTER:-0}" name hint
        if [ "$role" = 4 ]; then
            step off "the cluster's door: not opened on this machine"
            return 0
        fi
        if [ "$role" = 5 ]; then
            step failed "the update is not finished: the accounts on this machine could not be read, so its role was not decided and the cluster's door was not opened: run \`ragon-admin node upgrade\`, then \`ragon-admin node door --install\`"
            return 0
        fi
        if [ "$NODE_ROOT" != 1 ]; then
            step off "the cluster's door: --no-host-setup (\`ragon-admin node door --install\` opens it)"
            return 0
        fi
        say ""
        install_door || door=$?
        # 3: another machine has the name (FRONTDOOR OP20). Ask only when the question can be seen.
        while [ "$door" = 3 ] && [ "$joins" != 1 ] && [ ! -f /dev/stdout ] && have_terminal; do
            printf '   Another name for this cluster, for example office (Enter if this machine joins the one that has it): '
            name=""
            if [ -t 0 ]; then read -r name || true; else read -r name < /dev/tty || true; fi
            if [ -z "$name" ]; then
                joins=1
                # The answer was "First machine", and it was not: from here on this machine joins.
                if [ "$NEW_MACHINE" = 1 ] && [ "$ASKED_JOIN" = 0 ]; then joins_cluster; fi
                break
            fi
            door=0
            install_door --name "$name" || door=$?
        done
        if [ "$door" = 0 ]; then
            step done "the web page, sign-in and the models on one address, port 443 (\`ragon-admin node door\` shows it)"
        elif [ "$door" = 3 ] && [ "$joins" = 1 ]; then
            step off "the cluster's name: the machine this one joins has it (for a cluster of its own: \`ragon-admin node door --install --name <name>\`)"
        else
            [ "$door" = 3 ] && hint="the cluster's name is taken: \`ragon-admin node door --install --name <name>\` takes another; nothing to do if this machine joins that cluster" \
                || hint="\`ragon-admin node door --install\` opens it"
            step failed "the cluster's door: $hint"
        fi
    }
    ASKED_JOIN=0
    if [ "$INSTALL_KIND" = join ]; then ASKED_JOIN=1; else open_door; fi
    # Before anything serves: this machine waits for a primary, and is none itself (FRONTDOOR R4).
    if [ "$INSTALL_KIND" = join ] && ! admin node wait >> "$LOG" 2>&1; then
        step failed "waiting for a primary: \`ragon-admin node wait\` failed, see $LOG"
    fi
    # Then it is offered to the local network: the model, web search and the web UI, to every
    # machine on it (the command says so). No question is asked; --no-advertise is the opt-out.
    if [ "$ADVERTISE" = 1 ]; then
        say ""
        if admin node enable --yes; then
            step done "advertised on the local network (\`ragon-admin node disable\` stops it)"
        else
            step failed "advertising: \`ragon-admin node enable\` says why"
        fi
    else
        step off "advertising: --no-advertise (\`ragon-admin node enable\` offers this node later)"
    fi

    # Pairing by request is a switch of its own, on unless config.toml says otherwise
    # (`node_pairing_v2`). A setting somebody wrote is never changed.
    pairing_on() { admin node features 2>/dev/null | grep -q '"node_pairing_v2": true'; }

    # The list of primaries, the request and the wait for the admin's approval. It uses the terminal, also
    # when this script's own input or output is a pipe (`curl … | bash`, `… | tee log`), and keeps the code
    # out of the install log. 0: a node of that primary now. 4: none was found, and this is the first
    # machine instead.
    request_pairing() {
        # Fixed numbers: bash picks a free one (`exec {in}<`) only from 4.1 on, and a Mac's own is 3.2.
        exec 7<&0 8>&1
        if [ ! -t 0 ]; then exec 7< /dev/tty; fi
        if [ ! -t 1 ] && (exec > /dev/tty) 2>/dev/null; then exec 8> /dev/tty; fi
        "$VENV_DIR/bin/ragon-admin" node request --installer <&7 >&8 7<&- 8>&-
    }
    if [ "$INSTALL_KIND" = join ]; then
        request=1
        # An update of a machine that waits changes nothing: no question, no request.
        pairing_on || request=2
        if [ "$request" = 2 ]; then
            step todo "not paired yet: node pairing is off in $NODE_CONFIG/config.toml; set \`node_pairing_v2 = true\` under [features], then run \`ragon-admin node request\`"
        elif [ "$NEW_MACHINE" = 0 ] || ! have_terminal; then
            step todo "not paired yet: run \`ragon-admin node request\` here, in a terminal"
        else
            request=0
            say ""
            (request_pairing) || request=$?
            case "$request" in
                0) PAIRED=1; rm -f "$JOINING"; step done "added to the cluster (\`ragon-admin node status\` shows its primary)" ;;
                4) INSTALL_KIND="first"; ASKED_JOIN=1; rm -f "$JOINING"; advise_first_machine; open_door ;;
                *) step todo "not paired yet: run \`ragon-admin node request\` here; the primary must not set \`node_pairing_v2 = false\` under [features] in its config.toml, and an admin there who approves" ;;
            esac
        fi
    fi

    # The model: downloaded, then served. Docker is reached through `sg docker` when this login
    # predates the group (`node provision` does the same, FleetSession.with_docker_group).
    with_docker() {
        if id -nG | tr ' ' '\n' | grep -qx docker \
            || ! id -nG "$USER_NAME" | tr ' ' '\n' | grep -qx docker \
            || ! command -v sg > /dev/null 2>&1; then
            admin "$@"
        else
            sg docker -c "$(printf '%q ' "$VENV_DIR/bin/ragon-admin" "$@") < /dev/null"
        fi
    }
    # An image-search container of 0.9.11 or earlier sends usage statistics to its maker. `server
    # start` replaces it too, but an update may end without one (#2279).
    if [ "$existing_admin" = 1 ] && ! with_docker images renew; then
        say "⚠️  The older image search container may still send usage statistics to its maker: run \`ragon-admin images renew\` once Docker answers."
    fi
    # The local file index's run-time files: PDFium, ONNX Runtime and its embedding model, about
    # 320 MB, each pinned and checked (`ragon-admin docs setup`; ragon-docs itself opens no socket).
    case " $INSTALLED " in
        *" ragon-docs "*)
            if [ "$MODEL" = 1 ]; then
                say ""
                say "⬇️  Downloading what the local file index loads (about 320 MB) ... log: $LOG"
                if admin docs setup >> "$LOG" 2>&1; then
                    step done "local file index: PDFium, ONNX Runtime and its embedding model installed"
                else
                    step failed "local file index: \`ragon-admin docs setup\` failed, see $LOG"
                fi
            else
                step off "local file index: --no-model (\`ragon-admin docs setup\` installs what it loads)"
            fi
            ;;
    esac

    # The folders the model server's containers mount, made by this user first: Docker makes a
    # missing mount folder as root, and the start after it then failed (0.9.10 on a new account).
    # `server start` does the same (HostMountSources); a folder left root-owned is named, never
    # chowned here.
    mkdir -p "$HOME/.cache/dreamference/vllm" 2> /dev/null || true
    if [ ! -w "$HOME/.cache/dreamference" ] || [ ! -w "$HOME/.cache/dreamference/vllm" ]; then
        step failed "cache folder: $HOME/.cache/dreamference is not this user's (Docker made it as root); run \`sudo chown -R $(id -un):$(id -gn) $HOME/.cache/dreamference\` and then \`ragon-admin server start\`"
    fi
    if [ "$INSTALL_KIND" = join ]; then
        step off "model: none downloaded, the primary sends its own once this machine is paired"
    elif [ "$MODEL" = 1 ] && [ "$DISK_SHORT" -gt 0 ]; then
        # "Add to my cluster" found no primary, and this is the first machine after all.
        step todo "no model yet: free at least $DISK_SHORT GB, then run \`ragon-admin server start\`, which downloads and serves it"
    elif [ "$MODEL" = 1 ]; then
        say ""
        say "⬇️  Downloading the default model (tens of GB; this is the long part) ... log: $LOG"
        if with_docker model download >> "$LOG" 2>&1; then
            step done "default model downloaded"
            say "🚀 Starting the model server ... log: $LOG"
            if with_docker server start >> "$LOG" 2>&1; then
                step done "model server started (\`ragon-admin status\`)"
            else
                step failed "model server: \`ragon-admin server start\` failed, see $LOG"
            fi
        else
            step failed "default model: \`ragon-admin model download\` failed, see $LOG"
            step failed "model server: not started, because the model is missing; \`ragon-admin server start\` downloads and starts it"
        fi
    else
        step off "model: --no-model (\`ragon-admin server start\` downloads and serves it)"
    fi

    # Advertising can restart the running web service on the new scheduler. The migration
    # itself keeps the old timer if there is still no scheduler, including with --no-advertise.
    if [ "$existing_admin" = 1 ]; then
        if ! CODEX_HOME="$HOME/.ragon" admin night migrate --from-update; then
            say "⚠️  Night Shift migration did not complete. Run \`ragon-admin night migrate --from-update\` after the automation scheduler starts."
        fi
    fi
fi

# -- the Mac node ------------------------------------------------------------------------------

# "Add to my cluster" on a Mac (FRONTDOOR R2), as on Linux: the list of primaries, the request and the
# wait for the admin, on the terminal and never in the install log. With the pairing switch off nothing is
# asked, as on Linux. 0: a node of that primary now. 4: none was found, and this is a
# first machine instead, which needs no Remote Login: the request looks for a primary before it looks
# for the SSH server. Anything else: the answer is kept, and the next run goes on with it.
mac_join_cluster() {
    local request=0 again="ragon node request"
    if ! mac_pairing_enabled; then
        step todo "not paired yet: node pairing is off in $NODE_CONFIG/config.toml, or Ragon cannot read that file; set \`node_pairing_v2 = true\` under [features], then run \`ragon node request\`"
        return 0
    fi
    if ( : < /dev/tty ) 2>/dev/null; then
        say ""
        # Without --switched-on: ragon reads the switch itself, also after its last question.
        "$MAC_PREFIX/bin/ragon" node request --join < /dev/tty > /dev/tty 2>&1 || request=$?
    else
        request="no terminal"
    fi
    case "$request" in
        0) PAIRED=1; rm -f "$JOINING"; step done "added to the cluster"; return 0 ;;
        4) rm -f "$JOINING"; INSTALL_KIND="first"; return 0 ;;
    esac
    # It follows a primary now, and a new request would be refused. Only the last step is missing.
    if has_role || mac_daemon_pinned; then
        PAIRED=2
        rm -f "$JOINING"
        step todo "this Mac follows its primary now, but the pairing is not complete: the primary sends the certificate within a day, or at once with \`ragon-admin node certificates --renew\` there"
        return 0
    fi
    # The request names the node id, so the command alone would refuse at every run.
    if [ "$MAC_NO_ID" = 1 ]; then
        step todo "not paired yet: a primary finds this Mac by its node id, which --no-advertise leaves out. Run this installer again without --no-advertise; it goes on with your answer."
        return 0
    fi
    if [ "$(mac_remote_login_state)" != on ]; then
        step todo "not paired yet: a primary reaches this Mac over Remote Login (SSH). Switch it on in $MAC_SSH_SETTINGS, then run \`$again\` here."
        return 0
    fi
    case "$request" in
        "no terminal") step todo "not paired yet: run \`$again\` here, in a terminal" ;;
        *) step todo "not paired yet: run \`$again\` here; the primary must not set \`node_pairing_v2 = false\` under [features] in its config.toml, and an admin there who approves" ;;
    esac
}

if [ "$MAC_NODE" = 1 ]; then
    mkdir -p "$LOG_DIR"
    say "🍎 Setting this Mac up as a node (log: $LOG) ..."

    # The engine and a root-owned ragon: the daemon runs nothing a user can rewrite.
    MAC_BROKEN=""
    MAC_RAGON_REPLACED=0
    mac_lock
    if mac_record_begin && mac_note data - "$MAC_PREFIX/install.flock" \
        && mac_note_new dir "$MAC_PREFIX/bin" && mac_note_new data "$MAC_PREFIX/remote-login.flock" \
        && mac_folder "$MAC_PREFIX/bin" \
        && mac_step_begin && mac_program ragon && MAC_RAGON_REPLACED=1 \
        && case " $INSTALLED " in
            # The daemon's Admin and supervisor look for it beside its ragon; an older release has none.
            *" ragon-telemetry-export "*) mac_program ragon-telemetry-export ;;
        esac; then
        step done "ragon for the node daemon, root-owned, in $MAC_PREFIX/bin"
    else
        MAC_BROKEN="ragon"
        step failed "ragon for the node daemon: could not copy it into $MAC_PREFIX/bin, see $LOG"
    fi
    # An interrupted update belongs to the ragon that was replaced, even when a later step fails.
    if [ "$MAC_RAGON_REPLACED" = 1 ] \
        && { [ -e "$MAC_PREFIX/.engine-update-pending" ] || [ -L "$MAC_PREFIX/.engine-update-pending" ]; }; then
        if ! mac_root rm -f "$MAC_PREFIX/bin/ragon.previous" "$MAC_PREFIX/bin/ragon-telemetry-export.previous" \
            || ! mac_root rm -f "$MAC_PREFIX/.engine-update-pending"; then
            step failed "node update: could not clear the interrupted update in $MAC_PREFIX; run this script again"
        fi
    fi
    engine_version="${ENGINE#ragon-engine-macos-arm64-}"; engine_version="${engine_version%.tar.gz}"
    staged="$MAC_STEP/engine"; engine_dir="$MAC_PREFIX/engine-$engine_version"
    engine_backup="$MAC_PREFIX/.engine-$engine_version.old"
    if { [ -e "$engine_dir" ] || [ ! -e "$engine_backup" ] || mac_root mv -h "$engine_backup" "$engine_dir"; } \
        && mac_take "$ENGINE" \
        && mac_root install -d -m 0755 -o root -g wheel "$staged" \
        && mac_root tar -xzf "$MAC_STEP/$ENGINE" -C "$staged" \
        && mac_note_engine "$staged" \
        && mac_root chown -R root:wheel "$staged" \
        && mac_root rm -rf "$MAC_PREFIX/.engine-$engine_version.new" "$engine_backup" \
        && { [ ! -e "$engine_dir" ] || mac_root mv "$engine_dir" "$engine_backup"; } \
        && { mac_root mv "$staged" "$engine_dir" \
            || { [ ! -e "$engine_dir" ] && [ -e "$engine_backup" ] && mac_root mv -h "$engine_backup" "$engine_dir"; false; }; } \
        && mac_root rm -rf "$engine_backup" \
        && mac_note link "engine-$engine_version" "$MAC_PREFIX/engine" \
        && mac_root ln -sfn "engine-$engine_version" "$MAC_PREFIX/engine"; then
        step done "engine $engine_version in $MAC_PREFIX/engine, checked against SHA256SUMS, root-owned"
    else
        MAC_BROKEN="$MAC_BROKEN engine"
        step failed "engine: could not unpack $ENGINE into $MAC_PREFIX, see $LOG"
    fi
    mac_step_end || true

    # The role account runs the daemon and has no shell; a re-run keeps what exists.
    if mac_account "$MAC_ROLE_USER" "Ragon node" /usr/bin/false "$MAC_STATE/node" \
        && mac_note_state \
        && mac_folder "$MAC_STATE" \
        && mac_root install -d -m 0750 -o "$MAC_ROLE_USER" -g "$MAC_ROLE_USER" "$MAC_STATE/node" \
        && mac_jobs_folder \
        && mac_file node folder logs/x && mac_adopt; then
        step done "account $MAC_ROLE_USER (hidden, no password, no shell) and $MAC_STATE"
    else
        MAC_BROKEN="$MAC_BROKEN account"
        step failed "account: could not create $MAC_ROLE_USER or $MAC_STATE, see $LOG"
    fi

    MAC_MODEL_OK=0
    if [ "$MODEL" = 1 ] && [ "${MAC_BROKEN#*account}" != "$MAC_BROKEN" ]; then
        step failed "model: not downloaded without the account $MAC_ROLE_USER; run this again"
    elif [ "$MODEL" = 1 ]; then
        say "📥 Downloading the model into $MAC_STATE/node (resumable; run this again if it stops) ..."
        if printf '%s\n' "$MODEL_LIST" | mac_model_fetch; then
            MAC_MODEL_OK=1
            step done "model: $MAC_MODEL_REPO, the DFlash2 drafter and its sparse head, in $MAC_STATE/node"
        else
            step failed "model: the download stopped or a file did not match its checksum, see $LOG; run this again to resume"
        fi
    else
        step off "model: --no-model"
    fi

    # Offered on the local network: the node id the daemon advertises with (Bonjour, _ragon-node._tcp).
    # The engine listens on the LAN either way (the LAN is trusted, §7); --no-advertise only keeps
    # it out of the clients' browse.
    MAC_ID="$MAC_STATE/.config/dreamference/node-id"
    MAC_NO_ID=0
    MAC_ADVERTISED=""
    if [ "$ADVERTISE" = 0 ]; then
        if $SUDO test -s "$MAC_ID" < /dev/null 2>/dev/null; then
            step off "advertisement: --no-advertise, but $MAC_ID from an earlier install still offers the node (\`sudo rm\` it to stop)"
        else
            MAC_NO_ID=1
            step off "advertisement: --no-advertise (no node id, so clients do not find this node by themselves)"
        fi
    elif [ "${MAC_BROKEN#*account}" != "$MAC_BROKEN" ]; then
        step failed "advertisement: no node id without the account $MAC_ROLE_USER; run this again"
    elif node_id="$(mac_node_id)"; then
        MAC_ADVERTISED="$node_id" # said once the service that announces it is there
    else
        step failed "advertisement: could not write the node id $MAC_ID, see $LOG"
    fi
    # An unsigned engine is refused incoming connections while the application firewall is on (MN7:
    # signed at 1.0), so the installer adds no firewall rule before then and says what to allow.
    if [ -x "$MAC_FIREWALL" ] && "$MAC_FIREWALL" --getglobalstate 2>/dev/null | grep -q 'State = [12]'; then
        step off "firewall: macOS's firewall is on; allow incoming connections for ragon-serve when macOS asks, or in System Settings > Network > Firewall > Options, so clients reach the model on port 8000"
    fi

    # An earlier installer could have initialized this directory as root. Leave ownership changes
    # to the user and name only this directory, without following symlinks.
    if [ -d "$HOME/.ragon" ] && [ ! -L "$HOME/.ragon" ] \
        && [ "$(stat -f %u "$HOME/.ragon" 2>/dev/null)" = 0 ]; then
        printf -v repair_home '%q' "$HOME/.ragon"
        say "⚠️  An earlier install left $HOME/.ragon owned by root. Run \`sudo chown -hRP $(id -u):$(id -g) $repair_home\` to use Ragon from this account."
    fi

    # The daemon: the release's own ragon writes and loads its LaunchDaemon, as the role account.
    if [ -n "$MAC_BROKEN" ]; then
        step failed "node daemon: not installed, a step before it failed ($MAC_BROKEN); run this again"
    elif mac_note daemon "$MAC_LABEL" "$MAC_STATE/node" \
        && mac_install_daemon; then
        step done "node daemon $MAC_LABEL (ragon server install, mode $MAC_MODE), started at every boot as $MAC_ROLE_USER"
        if [ -n "$MAC_ADVERTISED" ]; then
            step done "advertised on the local network as node $MAC_ADVERTISED (\`ragon\` on your other computers finds it)"
        fi
    elif [ "$MODEL" = 0 ] && ! $SUDO test -e "$MAC_STATE/node/model" < /dev/null 2>/dev/null; then
        step failed "node daemon: not installed, there is no model yet in $MAC_STATE/node (--no-model); run this again without --no-model, or see $LOG"
    else
        step failed "node daemon: \`ragon server install\` failed (this release's ragon may not have it), see $LOG"
    fi

    # The sidecars install from the verified, root-owned engine payload. A payload without them
    # is a broken release: say so and exit non-zero (it used to skip them and exit 0).
    sidecars="$MAC_PREFIX/engine/sidecars"
    if [ -z "$MAC_BROKEN" ] && [ -d "$sidecars" ]; then
        sidecar_args=(install --bundle "$sidecars")
        if [ -f "$sidecars/platform.json" ]; then sidecar_args+=(--entry "$sidecars/platform.json"); fi
        # -B: no .pyc files, which would be in the engine's folder and in no record.
        if mac_note_sidecars \
            && { mac_root "$sidecars/python/bin/python3" -I -B -m dreamference.chat.mac_sidecars "${sidecar_args[@]}"; sidecars_rc=$?; mac_note_settings && [ "$sidecars_rc" = 0 ]; }; then
            step done "sidecar daemons configured"
        else
            step failed "sidecar daemons: the packed runtime could not install them"
        fi
    elif [ -z "$MAC_BROKEN" ]; then
        step failed "sidecar daemons: this engine payload has no sidecars/ (search, speech and image search not installed); use a release that packs them"
    fi

    mac_unlock
    # Offer this only once the node can be used, with no pending install failure.
    case " ${STEPS[*]} " in
        *' failed|'*) ;;
        *)
            mac_host_setup
            mac_offer_remote_login
            if [ "$INSTALL_KIND" = join ]; then
                if [ "$PAIRED" = 0 ]; then mac_join_cluster; fi
            elif [ "$KIND_ANSWERED" = 0 ]; then
                mac_offer_pairing
            fi
            # The desktop app asks the same question at its first start, unless it was answered here.
            if [ "$KIND_ANSWERED" = 1 ]; then
                { mkdir -p "$NODE_CONFIG" && printf '%s\n' "$INSTALL_KIND" > "$NODE_CONFIG/install-kind"; } 2>> "$LOG" \
                    || say "⚠️  Could not save the answer in $NODE_CONFIG/install-kind; the desktop app asks again."
            fi
            ;;
    esac

    # No egress audit on a Mac in 0.9.10: `ragon audit egress` is the Windows one (it answers "this
    # one is for Windows" and exit 2 anywhere else) and `ragon-admin audit egress` traces with strace,
    # which macOS has not. Said as off, not failed, so a good install ends with exit 0.
    step off "egress audit: not on a Mac yet (the audits are strace on Linux and the Windows one)"
fi

# -- system updates, installed if asked --------------------------------------------------------

UPDATE_COMMANDS="sudo apt-get update && sudo apt-get full-upgrade"
FIRMWARE_COMMANDS="sudo fwupdmgr refresh && sudo fwupdmgr update"
if [ "$INSTALL_UPDATES" = 1 ]; then
    mkdir -p "$LOG_DIR"
    say ""
    say "📦 Installing the system updates ... log: $LOG"
    if [ -n "$UPGRADES" ]; then
        if $SUDO env DEBIAN_FRONTEND=noninteractive apt-get -o DPkg::Lock::Timeout=600 \
                -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold -y full-upgrade \
                >> "$LOG" 2>&1 < /dev/null; then
            step done "system packages upgraded ($(printf '%s' "$UPGRADES" | wc -w | tr -d ' '))"
            REBOOT=1
        else
            step failed "system packages: \`$UPDATE_COMMANDS\` failed, see $LOG"
        fi
    fi
    if [ -n "$FIRMWARE" ]; then
        if $SUDO fwupdmgr update -y --no-reboot-check >> "$LOG" 2>&1 < /dev/null; then
            step done "firmware staged; it is written during the next reboot"
            REBOOT=1
        else
            step failed "firmware: \`$FIRMWARE_COMMANDS\` failed, see $LOG"
        fi
    fi
elif [ -n "$UPGRADES" ] || [ -n "$FIRMWARE" ]; then
    detail=""
    if [ -n "$UPGRADES" ]; then
        detail="$(printf '%s' "$UPGRADES" | wc -w | tr -d ' ') package(s)"
        if [ -n "$NVIDIA_UPGRADES" ]; then detail="$detail, NVIDIA's: $NVIDIA_UPGRADES"; fi
        detail="$detail; install: $UPDATE_COMMANDS"
    fi
    if [ -n "$FIRMWARE" ]; then
        detail="${detail:+$detail; }$(printf '%s' "$FIRMWARE" | grep -c .) firmware update(s); install: $FIRMWARE_COMMANDS"
    fi
    step available "system updates, available, not installed: $detail; then reboot"
fi

# -- the summary -----------------------------------------------------------------------------

case ":$USER_PATH:" in
    *":$LINK_DIR:"*) ;;
    *)
        # The profile the user's login shell reads: zsh is the Mac's default.
        case "${SHELL:-}" in
            */bash) if [ "$os" = "apple-darwin" ]; then PROFILE="~/.bash_profile"; else PROFILE="~/.bashrc"; fi ;;
            */zsh) PROFILE="~/.zprofile" ;;
            *) if [ "$os" = "apple-darwin" ]; then PROFILE="~/.zprofile"; else PROFILE="~/.profile"; fi ;;
        esac
        say ""
        say "⚠️  $LINK_DIR is not on your PATH. Add it for new terminals, then open a new one:"
        say "     echo 'export PATH=\"\$HOME/.local/bin:\$PATH\"' >> $PROFILE"
        ;;
esac

# The client's summary lists no steps, so there each line is said at once.
service_step() {
    step "$1" "services: $2"
    if [ "$ROLE" != node ]; then
        case "$1" in done) say "✅ services: $2" ;; todo) say "👉 services: $2" ;; failed) fail "services: $2" ;; esac
    fi
}
# What a service of this user runs, by the program itself and not by its process number, which says
# nothing of one that started during the install. RUNS: installed, old, other (a copy elsewhere that this
# install did not replace: PROGRAM), guarded (an older one, kept by the update rollback), stopped, failed
# or unknown; PID: its process.
service_look() {
    local said active load same=0
    RUNS=unknown PID="" PROGRAM=""
    if ! said="$(systemctl --user show --property=LoadState,ActiveState,MainPID,ExecStart "$1" 2>/dev/null < /dev/null)"; then
        service_configured "$1" || RUNS=stopped
        return 0
    fi
    active="$(printf '%s\n' "$said" | sed -n 's/^ActiveState=//p')"
    load="$(printf '%s\n' "$said" | sed -n 's/^LoadState=//p')"
    PID="$(printf '%s\n' "$said" | sed -n 's/^MainPID=//p')"
    PROGRAM="$(printf '%s\n' "$said" | sed -n 's/^ExecStart={ path=\(.*\) ; argv\[\]=.*/\1/p' | head -n 1)"
    case "$load:$active" in
        *:failed) RUNS=failed; return 0 ;;
        *:inactive | *:deactivating) RUNS=stopped; return 0 ;;
    esac
    case "$PID" in '' | 0 | *[!0-9]*) return 0 ;; esac
    cmp -s "/proc/$PID/exe" "$INSTALL_DIR/bin/ragon" 2>/dev/null || same=$?
    case "$same" in
        0) RUNS=installed ;;
        1)
            # The guard of the update rollback starts the version on record, whatever is installed here.
            if [ "${PROGRAM##*/}" = ragon-rescue ]; then RUNS=guarded
            elif [ -z "$PROGRAM" ] || [ "$PROGRAM" -ef "$INSTALL_DIR/bin/ragon" ]; then RUNS=old
            else RUNS=other; fi ;;
    esac
}
# Whether a unit of that name is anywhere the user's systemd reads, for when it cannot be asked.
service_configured() {
    local folder
    for folder in "${XDG_CONFIG_HOME:-$HOME/.config}" "$HOME/.config" "${XDG_DATA_HOME:-$HOME/.local/share}" \
        "${XDG_RUNTIME_DIR:-/run}" /etc /run /usr/local/lib /usr/local/share /usr/lib /usr/share; do
        [ ! -e "$folder/systemd/user/$1" ] || return 0
    done
    return 1
}
# The web server before the chat bridge that talks to it. A stopped one stays stopped. The lock of the
# programs is held until each has been looked at again: another install or `ragon update` neither swaps
# them nor restarts a service meanwhile, and finds them renewed afterwards.
restart_services() {
    local entry unit pid locked=0 again="" unasked="" new="" down="" stopped=""
    if { exec 7<> "$CLIENT_LOCK"; } 2>/dev/null; then
        if take_lock 7 30; then locked=1; fi
    fi
    for unit in ragon-web.service ragon-chat.service ragon-sync.service; do
        service_look "$unit"
        case "$RUNS" in
            unknown) unasked="$unasked $unit" ;;
            guarded)
                service_step todo "$unit is guarded by the update rollback and still runs the version on its record. Leave the unit as it is: \`ragon update\` starts it on the new version." ;;
            other)
                service_step todo "$unit runs $PROGRAM, which this install did not replace. Inspect the existing unit with \`systemctl --user cat $unit\`. Change only the executable in its effective ExecStart to $INSTALL_DIR/bin/ragon, keeping its arguments and the other unit settings. Then run \`systemctl --user daemon-reload\` and \`systemctl --user restart $unit\`" ;;
            old)
                # From a terminal in the web page this script would end with the service.
                if [ "$locked" = 0 ] || grep -q "/$unit" /proc/self/cgroup 2>/dev/null; then
                    unasked="$unasked $unit"
                else
                    again="$again $unit"
                fi ;;
        esac
    done
    [ -z "$unasked" ] || service_step todo "these may still run the version before this one; if they run: \`systemctl --user try-restart$unasked\`"
    if [ -n "$again" ]; then
        say ""
        say "🔁 Starting again on the new programs:$again. An answer being written there right now stops; ask again."
        for unit in $again; do
            systemctl --user try-restart "$unit" > /dev/null 2>&1 < /dev/null || true
            service_look "$unit"
            new="$new $unit=$PID"
        done
        # systemd calls one that ends at once started too: it is up when it is the same process later.
        sleep 3
        again=""
        for entry in $new; do
            unit="${entry%=*}"; pid="${entry##*=}"
            service_look "$unit"
            if [ "$RUNS" = installed ] && [ "$PID" = "$pid" ]; then again="$again $unit"
            elif [ "$RUNS" = stopped ]; then stopped="$stopped $unit"
            else down="$down $unit"; fi
        done
        [ -z "$again" ] || service_step done "started again on the new programs:$again"
        [ -z "$stopped" ] || service_step todo "stopped meanwhile and left so:$stopped; \`systemctl --user start$stopped\` starts them"
        [ -z "$down" ] || service_step failed "did not start again on the new programs:$down; run \`systemctl --user restart$down\`, and \`systemctl --user status$down\` says why"
    fi
    { exec 7>&-; } 2>/dev/null || true
    return 0
}
name_account_web_services() {
    local said old
    [ -n "$ACCOUNT_WEB_BEFORE_SWAP" ] || return 0
    said="$(systemctl --system show \
        --property=Id,ActiveState,MainPID,ExecMainStartTimestampMonotonic,BindReadOnlyPaths,ExecStart \
        'ragon-web-acct-*.service' 2>/dev/null < /dev/null)" || return 0
    # Account homes run the launcher's path inside a read-only bind of the node install.
    old="$(printf '%s\n' "$said" | ACCOUNT_INSTALL="$INSTALL_DIR" awk -v before="$ACCOUNT_WEB_BEFORE_SWAP" '
        BEGIN { RS=""; FS="\n"; bind="BindReadOnlyPaths=" ENVIRON["ACCOUNT_INSTALL"] ":/opt/ragon-node" }
        {
            id=""; at=0; running=0; pid=0; mounted=0; launcher=0
            for (i=1; i<=NF; i++) {
                if ($i ~ /^Id=ragon-web-acct-[a-z0-9]+[.]service$/) id=substr($i, 4)
                if ($i ~ /^ExecMainStartTimestampMonotonic=[0-9]+$/) { split($i, field, "="); at=field[2]+0 }
                if ($i == "ActiveState=active") running=1
                if ($i ~ /^MainPID=[1-9][0-9]*$/) pid=1
                if ($i == bind || $i == bind ":rbind") mounted=1
                if (index($i, "ExecStart={ path=/opt/ragon-node/bin/ragon ; ") == 1) launcher=1
            }
            if (id && at > 0 && at < before && running && pid && mounted && launcher) printf " %s", id
        }')"
    if [ -n "$old" ]; then
        service_step todo "these account web services started before the program was replaced:$old; run \`sudo systemctl try-restart$old\`"
    fi
}
if [ "$os" = "unknown-linux-gnu" ]; then name_account_web_services; restart_services; fi

FAILED=0
say ""
if [ "$ROLE" = "node" ]; then
    say "━━ Ragon $TAG on $(uname -n 2>/dev/null || echo this machine) ━━"
    for entry in "${STEPS[@]}"; do
        state="${entry%%|*}"; text="${entry#*|}"
        case "$state" in
            done)      say "  ✅ $text" ;;
            failed)    say "  ❌ $text"; FAILED=1 ;;
            off)       say "  ⚪ $text" ;;
            available) say "  📦 $text" ;;
            todo)      say "  👉 $text" ;;
            deferred)  say "  ⏸  $text" ;;
        esac
    done
    if [ "${REBOOT:-0}" = 1 ]; then
        say "  🔁 Reboot now to finish the updates: sudo reboot. The model server comes back by itself"
        say "     (Docker restarts it); the firmware is written during that reboot."
    fi
    if [ "$PLATFORM" = "strix-halo" ]; then
        say "  🔌 Power: for the node to return after a power loss, set \"Restore on AC power loss\" / \"Power on after power failure\" in the PC's firmware; Ragon cannot set it."
    fi
    say ""
    if [ "${upgraded:-0}" = 1 ]; then
        admin node upgrade --notice || true
    elif [ "${existing_admin:-0}" = 1 ]; then
        # The notice above says it too. Here no role was settled, but a server may run without its guard.
        admin server guard || true
    fi
    if [ "$FAILED" = 0 ] && [ -n "$UNFINISHED" ]; then rm -f "$UNFINISHED"; fi
    if [ "$FAILED" = 1 ]; then
        say "⚠️  Not everything succeeded: the lines with ❌ say what to run. Log: $LOG"
    elif [ "$INSTALL_KIND" = join ] && [ "$PAIRED" = 1 ]; then
        say "🎉 Done. This machine works for its primary now; use \`ragon\` on your other computers as before."
    elif [ "$INSTALL_KIND" = join ] && [ "$PAIRED" = 2 ]; then
        say "🎉 Installed. This Mac works for its primary once the certificate is here: the line with 👉 says how."
    elif [ "$INSTALL_KIND" = join ] && [ "$MAC_NODE" = 1 ]; then
        say "🎉 Installed. This Mac works alone until it is added to the cluster: the line with 👉 says how."
    elif [ "$INSTALL_KIND" = join ]; then
        say "🎉 Installed. This machine serves nothing until it is paired: the line with 👉 says how."
    elif [ "$ADVERTISE" = 1 ]; then
        say "🎉 Done. \`ragon\` is the terminal agent here, and \`ragon\` on your other computers finds this node."
    else
        say "🎉 Done. \`ragon\` is the terminal agent."
    fi
    if [ "$FAILED" = 0 ] && [ "$NEW_MACHINE" = 1 ] && [ "$INSTALL_KIND" = first ] && [ "$MAC_NODE" = 0 ]; then say "   $GROW_NOTE"; fi
elif [ "$APP_PROBE_FAILED" = 1 ]; then
    say "❌ The Desktop startup check failed. $app_diagnostic"
    FAILED=1
else
    for entry in "${STEPS[@]}"; do
        case "$entry" in
            "failed|desktop app:"*) say "❌ ${entry#*|}"; FAILED=1 ;;
        esac
    done
    if [ "$FAILED" = 0 ]; then
        say "🎉 Done. \`ragon\` needs a Ragon node to talk to: start one on a GB10 or an AMD Strix Halo (or on a Mac: run this installer there with --role node), or name one with \`ragon login --primary <address>\`; then run \`ragon\`."
    fi
fi
exit "$FAILED"
}

ragon_install "$@"
