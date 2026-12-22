#!/usr/bin/env bash
# Run on a disposable Linux Docker daemon. The arguments restart that daemon.
set -euo pipefail

if (( $# == 0 )); then
    echo "Usage: bash tests/integration/searxng-docker.sh RESTART_COMMAND [ARGS...]" >&2
    exit 2
fi

container=dreamference-searxng
network=dreamference-sidecars
docker info --format '{{.LiveRestoreEnabled}}' | grep -Fxq false
if docker container inspect "$container" >/dev/null 2>&1 ||
   docker network inspect "$network" >/dev/null 2>&1; then
    echo "SearXNG smoke test requires a fresh Docker daemon." >&2
    exit 2
fi

test_home=$(mktemp -d)
cleanup() {
    local status=$? image
    if (( status != 0 )); then
        docker logs --tail 30 "$container" >&2 || true
    fi
    image=$(docker container inspect --format '{{.Image}}' "$container" 2>/dev/null) || image=
    docker container rm -f "$container" >/dev/null 2>&1 || true
    docker network rm "$network" >/dev/null 2>&1 || true
    # SearXNG gives its settings folder to its own user, so only root can empty it.
    if [[ -n "$image" ]]; then
        docker run --rm --network none --user 0 --entrypoint rm \
            --volume "$test_home:/test-home" "$image" -rf /test-home/.config >&2 || true
    fi
    rm -rf -- "$test_home" || echo "Could not remove $test_home." >&2
    exit "$status"
}
trap cleanup EXIT

configure_offline_engine() {
    # Use the settings written on the first CLI start. Replace only the
    # engine selection, so the HTTP request still tests the default formats.
    local settings=/etc/searxng/settings.yml
    docker exec "$container_id" cat "$settings" |
        python -c '
import sys

import yaml

settings = yaml.safe_load(sys.stdin)
settings["use_default_settings"]["engines"] = {"keep_only": ["ci demo"]}
settings["engines"] = [
    {"name": "ci demo", "engine": "demo_offline", "shortcut": "ci", "disabled": False}
]
yaml.safe_dump(settings, sys.stdout)
' > "$test_home/offline.yml"
    docker exec --user 0 -i "$container_id" sh -c 'cat > "$1"' sh "$settings" \
        < "$test_home/offline.yml"
    docker restart "$container_id" >/dev/null
}

assert_loopback() {
    docker inspect --format '{{json .NetworkSettings.Ports}}' "$container" |
        python -c '
import ipaddress
import json
import sys

ports = json.load(sys.stdin) or {}
bindings = {port: entries for port, entries in ports.items() if entries}
if list(bindings) == ["8080/tcp"]:
    (binding, *extra) = bindings["8080/tcp"]
    if not extra and binding["HostPort"] == "8888" and ipaddress.IPv4Address(binding["HostIp"]).is_loopback:
        sys.exit(0)
sys.exit(f"Expected a single IPv4 loopback publication on port 8888, found {ports!r}")
'
}

assert_search() {
    local status
    # While SearXNG starts, Docker accepts connections and resets them. Retry until
    # any HTTP answer comes, so the search below fails at once on a wrong answer.
    if ! curl --ipv4 --noproxy '*' --silent --show-error --output /dev/null \
        --retry 45 --retry-delay 1 --retry-all-errors --retry-max-time 45 --max-time 5 \
        'http://localhost:8888/'; then
        echo "SearXNG did not answer on loopback." >&2
        return 1
    fi
    if ! status=$(curl --ipv4 --noproxy '*' --fail --silent --show-error \
        --retry 20 --retry-connrefused --retry-max-time 45 --max-time 5 \
        --output "$test_home/search.json" --write-out '%{http_code}' \
        --get 'http://localhost:8888/search' \
        --data-urlencode 'q=ci-fixture' --data-urlencode 'format=json' \
        --data-urlencode 'engines=ci demo'); then
        echo "SearXNG JSON search failed (HTTP $status)." >&2
        return 1
    fi
    python - "$test_home/search.json" <<'PY'
import json
import sys
from pathlib import Path

response = json.loads(Path(sys.argv[1]).read_text())
if response.get("query") != "ci-fixture" or not any(
    "ci demo" in result["engines"] for result in response.get("results", [])
):
    sys.exit("SearXNG did not return the offline fixture results")
PY
}

HOME="$test_home" XDG_CONFIG_HOME="$test_home/.config" ragon-admin searxng start
container_id=$(docker inspect --format '{{.Id}}' "$container")
policy=$(docker inspect --format '{{.HostConfig.RestartPolicy.Name}}' "$container_id")
if [[ "$policy" != unless-stopped ]]; then
    echo "Expected restart policy unless-stopped, found $policy" >&2
    exit 1
fi
assert_loopback
configure_offline_engine
assert_search
echo "SearXNG answered on loopback before the Docker restart."

started_at=$(docker inspect --format '{{.State.StartedAt}}' "$container_id")
"$@"
assert_search
if [[ "$(docker inspect --format '{{.Id}}' "$container")" != "$container_id" ]] ||
   [[ "$(docker inspect --format '{{.State.StartedAt}}' "$container_id")" == "$started_at" ]]; then
    echo "Docker did not restart the same SearXNG container." >&2
    exit 1
fi
assert_loopback
echo "The same SearXNG container restarted and answered on loopback."
