#!/usr/bin/env bash
# Run through tests/test_node_provision_ssh.py, using a local image prepared from Dockerfile.
set -euo pipefail

fixture=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
source_tree=${1:-$(cd "$fixture/../.." && pwd)}
prerequisites=${RAGON_NODE_PROVISION_TEST_IMAGE:?Set RAGON_NODE_PROVISION_TEST_IMAGE to a prepared local image}
image_id=$(docker image inspect --format '{{.Id}}' "$prerequisites")
scratch=$(mktemp -d)
name="ragon-node-provision-test-$(basename "$scratch" | tr '[:upper:]' '[:lower:]')"
image="$name:latest"
first="$name-a"
second="$name-b"

cleanup() {
    local rc=$? container remaining
    trap - EXIT
    trap '' INT TERM
    for container in "$first" "$second"; do
        docker rm -f "$container" >/dev/null 2>&1 || :
        if ! remaining=$(docker container ls -aq --filter "name=^/$container\$") ||
            [[ -n "$remaining" ]]; then
            echo "Could not confirm removal of container $container" >&2
            rc=125
        fi
    done
    docker network rm "$name" >/dev/null 2>&1 || :
    if ! remaining=$(docker network ls -q --filter "name=^$name\$") || [[ -n "$remaining" ]]; then
        echo "Could not confirm removal of network $name" >&2
        rc=125
    fi
    docker image rm "$image" >/dev/null 2>&1 || :
    if ! remaining=$(docker image ls -q --filter "reference=$image") || [[ -n "$remaining" ]]; then
        echo "Could not confirm removal of image $image" >&2
        rc=125
    fi
    rm -f "$scratch/password" && rmdir "$scratch" || rc=125
    exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Only disposable containers see the fixture password. No credentials, ports, devices or
# daemon sockets are shared with the host. The private network has no route to the internet.
openssl rand -hex 24 > "$scratch/password"
docker image tag "$image_id" "$image"
docker network create --internal "$name" >/dev/null
overlay=$(docker run --rm --name "$first" --pull=never --network none \
    --mount "type=bind,src=$source_tree/dreamference,dst=/src/dreamference,readonly" \
    -e PYTHONPATH=/src -e PYTHONDONTWRITEBYTECODE=1 "$image" \
    python -c 'from dreamference.remote.remote_settings import OVERLAY_DOMAIN; print(OVERLAY_DOMAIN)')
for node in "$first" "$second"; do
    docker run -d --init --pull=never --name "$node" --hostname "$node" \
        --network "$name" --network-alias "$node.$overlay" --pids-limit 128 \
        --cpus 1 --memory 1g --memory-swap 1g \
        --mount "type=bind,src=$source_tree/dreamference,dst=/src/dreamference,readonly" \
        --mount "type=bind,src=$fixture,dst=/test,readonly" \
        --mount "type=bind,src=$scratch/password,dst=/run/fixture-password,readonly" \
        -e PYTHONPATH=/src -e PYTHONDONTWRITEBYTECODE=1 "$image" sleep infinity >/dev/null
    docker exec "$node" bash /test/setup.sh
done

# Wait for the exec client as a child so a signal interrupts the wait and runs cleanup.
docker exec "$first" bash /test/exercise.sh "$first.$overlay" "$second.$overlay" &
wait "$!"
for node in "$first" "$second"; do
    docker exec "$node" bash /test/setup.sh verify-updated
done
echo 'PASS: provisioned two nodes over OpenSSH and updated both with --all'
