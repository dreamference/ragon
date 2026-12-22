#!/usr/bin/env bash
# Run after the green smoke test on the same disposable Linux Docker daemon.
set -euo pipefail

if (( $# == 0 )); then
    echo "Usage: bash tests/integration/searxng-docker-controls.sh RESTART_COMMAND [ARGS...]" >&2
    exit 2
fi

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
cp -R dreamference "$scratch/dreamference"

negative() {
    local expected=$1 status=0
    shift
    PYTHONPATH="$scratch" bash tests/integration/searxng-docker.sh "$@" \
        > "$scratch/negative.log" 2>&1 || status=$?
    if [[ "$status" != 1 ]] || ! grep -m 1 -F -- "$expected" "$scratch/negative.log"; then
        echo "Expected the smoke test to fail with: $expected" >&2
        tail -n 25 "$scratch/negative.log" >&2
        exit 1
    fi
}

replace_once() {
    python - "$@" <<'PY'
import sys
from pathlib import Path

path = Path(sys.argv[1])
before, after = sys.argv[2:]
text = path.read_text()
if text.count(before) != 1:
    sys.exit(f"Expected one mutation target in {path.name}")
path.write_text(text.replace(before, after))
PY
}

sidecar=dreamference/chat/searxng_sidecar.py
settings=dreamference/chat/searxng_settings.py

replace_once "$scratch/$sidecar" '"--restart",' '"--label",'
negative 'Expected restart policy unless-stopped' "$@"
cp "$sidecar" "$scratch/$sidecar"

replace_once "$scratch/$sidecar" '{NodeSettings.search_bind_address()}:{SEARXNG_HOST_PORT}' '{SEARXNG_HOST_PORT}'
negative 'Expected a single IPv4 loopback publication' "$@"
cp "$sidecar" "$scratch/$sidecar"

replace_once "$scratch/$settings" $'    - json\n' ''
negative 'SearXNG JSON search failed (HTTP 403).' "$@"
cp "$settings" "$scratch/$settings"

negative 'Docker did not restart the same SearXNG container.' true
