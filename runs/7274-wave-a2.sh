#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=local-searxng-image
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd -P)
cd "$root"
head=$(git rev-parse HEAD)
result=FAIL
container=
fixture=
finish() {
    if [[ -n $container ]]; then docker rm "$container" >/dev/null 2>&1 || true; fi
    if [[ -n $fixture ]]; then
        # The stock image has read-only directories. The exported fixture is ours.
        find "$fixture" -type d -exec chmod u+w {} + 2>/dev/null || true
        rm -rf -- "$fixture" || result=FAIL
    fi
    printf 'RUN-RESULT issue=7274 result=%s platform=linux head=%s needs=none\n' "$result" "$head"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT

python=${RUN_PYTHON:-python3}
if [[ -z ${RAGON_SEARCH_STANDIN_ROOTFS:-} ]]; then
    fixture=$(mktemp -d)
    image=$("$python" -c 'from dreamference.chat.searxng_sidecar import SEARXNG_IMAGE; print(SEARXNG_IMAGE)')
    container=$(docker create --network none --pull never "$image")
    mkdir -p "$fixture/rootfs"
    docker export "$container" | tar -xf - -C "$fixture/rootfs" --exclude=dev --exclude=proc --exclude=sys
    docker rm "$container" >/dev/null
    container=
    mkdir -p "$fixture/rootfs"/{dev,proc,proof,work}
    export RAGON_SEARCH_STANDIN_ROOTFS=$fixture/rootfs
fi

bash -n .github/scripts/release_check_machine.sh
bwrap --unshare-net --unshare-pid --die-with-parent --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp \
    --ro-bind "$RAGON_SEARCH_STANDIN_ROOTFS" "$RAGON_SEARCH_STANDIN_ROOTFS" --chdir "$root" \
    bash -c 'set -e; [[ $(ip -o link show | wc -l) == 1 ]]; exec "$@"' offline \
    "$python" -m pytest -p no:cacheprovider -q tests/test_real_services.py tests/test_search_standin.py
result=PASS
