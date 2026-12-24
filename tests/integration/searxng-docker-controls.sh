#!/usr/bin/env bash
# Run on the same disposable Linux Docker daemon as the smoke test.
set -euo pipefail

if (( $# == 0 )); then
    echo "Usage: bash tests/integration/searxng-docker-controls.sh RESTART_COMMAND [ARGS...]" >&2
    exit 2
fi

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
cp -R dreamference "$scratch/dreamference"
mkdir "$scratch/tmp"

# Expects one exit status and one line of output, and an empty temporary folder afterwards.
check() {
    local wanted=$1 expected=$2 status=0
    shift 2
    TMPDIR="$scratch/tmp" PYTHONPATH="$scratch" bash tests/integration/searxng-docker.sh "$@" \
        > "$scratch/smoke.log" 2>&1 || status=$?
    if [[ "$status" != "$wanted" ]] || ! grep -m 1 -F -- "$expected" "$scratch/smoke.log"; then
        echo "Expected exit $wanted with: $expected (found exit $status)" >&2
        tail -n 25 "$scratch/smoke.log" >&2
        exit 1
    fi
    if [[ -n "$(ls -A "$scratch/tmp")" ]]; then
        echo "The smoke test left its temporary folder behind." >&2
        tail -n 25 "$scratch/smoke.log" >&2
        exit 1
    fi
}

negative() {
    check 1 "$@"
}

replace_once() {
    python - "$@" <<'PY'
import sys
from pathlib import Path

path = Path(sys.argv[1])
before, after = sys.argv[2:]
text = path.read_text()
found = text.count(before)
if found != 1:
    sys.exit(f"Expected one mutation target in {path.name}, found {found}: {before!r}")
path.write_text(text.replace(before, after))
PY
}

sidecar=dreamference/chat/searxng_sidecar.py
settings=dreamference/chat/searxng_settings.py

check 0 'The same SearXNG container restarted and answered on loopback.' "$@"

replace_once "$scratch/$sidecar" '*ContainerRestart.args(),' '"--label", "ragon.control=no-restart",'
negative 'Expected restart policy unless-stopped' "$@"
cp "$sidecar" "$scratch/$sidecar"

replace_once "$scratch/$sidecar" '{NodeSettings.search_bind_address()}:{SEARXNG_HOST_PORT}' '{SEARXNG_HOST_PORT}'
negative 'Expected a single IPv4 loopback publication' "$@"
cp "$sidecar" "$scratch/$sidecar"

replace_once "$scratch/$settings" $'    - json\n' ''
negative 'SearXNG JSON search failed (HTTP 403).' "$@"
cp "$settings" "$scratch/$settings"

negative 'Docker did not restart the same SearXNG container.' true
