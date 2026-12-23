#!/usr/bin/env bash
# Opt-in live proof of the committed checkout. Pass a matching Linux ragon binary.
set -euo pipefail

if [[ ${1:-} == --serve ]]; then
    [[ -f /.dockerenv && $(id -u) == 2000 && $HOME == /rig/state/node ]]
    setsid nohup /opt/rig/bin/python -m dreamference.accounts.accounts_service </dev/null &
    timeout 30 bash -c 'until (: >/dev/tcp/localhost/18100) 2>/dev/null; do sleep 0.2; done'
    exec /rig/bin/ragon web serve --lan --port 8787
fi

if [[ $# != 1 || ! -x $1 ]]; then
    echo "Usage: bash scripts/ask_conformance_rig/run.sh PATH_TO_RAGON" >&2
    exit 2
fi
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
binary=$(realpath -- "$1")
fixture=askconf-proof-$(openssl rand -hex 8)
cleanup() {
    docker rm -fv "$fixture" >/dev/null 2>&1 || true
    docker network rm "$fixture" >/dev/null 2>&1 || true
    docker image rm "$fixture" >/dev/null 2>&1 || true
}
trap cleanup EXIT
docker build --quiet --tag "$fixture" "$root/scripts/ask_conformance_rig" >/dev/null
docker network create "$fixture" >/dev/null
# Systemd and the nested daemon need private cgroups. Neither the web node nor the forge
# publishes ports to the host, and no host control socket is mounted.
docker run -d --name "$fixture" --hostname askconf-node --network "$fixture" \
    --privileged --cgroupns=private --cpus=2 --cpu-shares=64 --memory=4g --memory-swap=4g \
    --tmpfs /run --tmpfs /run/lock \
    --mount "type=bind,src=$binary,dst=/rig/bin/ragon,readonly" "$fixture" >/dev/null
# Extract exact committed sources with archive permissions, independent of the host checkout's
# ownership or mode. In particular a build-host checkout may be accessible only to its owner.
docker exec "$fixture" mkdir -p /rig/repo
git -C "$root" archive HEAD | docker exec -i "$fixture" tar -xf - -C /rig/repo
docker exec "$fixture" bash -ec '
    timeout 60 bash -c '"'"'until systemctl show-environment >/dev/null 2>&1; do sleep 0.2; done'"'"'
    install -d -m 755 /run/sshd
    systemctl start docker.service user@2000.service
    runuser -u rig -- env XDG_RUNTIME_DIR=/run/user/2000 systemctl --user set-environment \
        HOME=/rig/state/node XDG_RUNTIME_DIR=/run/user/2000
'
docker exec --user rig --workdir /rig/state \
    --env HOME=/rig/account --env XDG_RUNTIME_DIR=/run/user/2000 \
    --env PYTHONPATH=/rig/repo --env RAGON_ASK_MODEL_URL=http://localhost:9 \
    "$fixture" /opt/rig/bin/python /rig/repo/scripts/ask_conformance_rig/self_test.py
