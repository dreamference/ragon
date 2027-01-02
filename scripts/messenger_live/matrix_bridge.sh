#!/usr/bin/env bash
# The built ragon's Matrix bridge on the homeserver of `ragon-admin matrix start` and `add-user`, over the real
# systemd socket proxy and socat's TLS (tracker #6872). Run only on a throwaway Linux machine with sudo, from
# the repository's root, with RAGON_MATRIX_DISPOSABLE=1 and RAGON_MESSENGER_BIN=<a built ragon>.
set -euo pipefail

fail() { echo "Matrix bridge: $*" >&2; exit 1; }

[[ ${RAGON_MATRIX_DISPOSABLE:-} == 1 ]] || fail "requires a disposable machine"
[[ -n ${RAGON_MESSENGER_BIN:-} && -x $RAGON_MESSENGER_BIN ]] || fail "RAGON_MESSENGER_BIN names no built ragon"
# A machine with this interface is enrolled in a real overlay.
! ip link show wt0 >/dev/null 2>&1 || fail "the overlay interface wt0 already exists"
unset DOCKER_CONTEXT
export DOCKER_HOST=unix:///var/run/docker.sock

packages=()
command -v docker >/dev/null || packages+=(docker.io)
command -v socat >/dev/null || packages+=(socat)
if ((${#packages[@]})); then
    sudo -n apt-get update -q
    sudo -n env DEBIAN_FRONTEND=noninteractive apt-get install -yq --no-install-recommends "${packages[@]}"
fi
# This login may be older than the docker group.
docker info >/dev/null 2>&1 || sudo -n chown "$(id -un)" /var/run/docker.sock
docker info >/dev/null || fail "Docker does not answer"

user=$(id -u)
sudo -n loginctl enable-linger "$(id -un)"
sudo -n systemctl start "user@$user.service"
export XDG_RUNTIME_DIR="/run/user/$user"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
systemctl --user show-environment >/dev/null || fail "no systemd user manager"

cleanup() {
    local rc=$?
    if ((rc)); then
        journalctl --user --no-pager -n 60 -u 'ragon-matrix-*' >&2 || true
    fi
    sudo -n ip link delete wt0 || true
    exit "$rc"
}
sudo -n ip link add wt0 type dummy
trap cleanup EXIT
sudo -n ip address add 100.64.0.1/32 dev wt0
sudo -n ip link set wt0 up

PYTHONPATH="$PWD" "${RUN_PYTHON:-python3}" tests/integration/matrix_bridge_smoke.py
