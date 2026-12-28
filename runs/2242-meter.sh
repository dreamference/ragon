#!/usr/bin/env bash
# est_minutes=3
# One meter counts every model request on HTTP once (tracker #2242, row W2 of the usage limits).
# It also cuts JSON answers at every byte, feeds lines of megabytes in small pieces and holds a write
# open while rows of usage overflow: what was received is charged, little is held, each loss is said.
# It starts gates, nodes and stand-in engines of its own on loopback ports and needs no model.
set -u
cd -- "$(dirname -- "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
result=FAIL
rc=1
work=$(mktemp -d) || exit 1
trap 'rm -rf -- "$work"' EXIT
# The nodes ask `docker ps` what runs; where Docker is not installed, nothing does.
if ! command -v docker >/dev/null; then
    mkdir "$work/bin"
    printf '#!/bin/sh\n[ "$1" = ps ]\n' >"$work/bin/docker"
    chmod +x "$work/bin/docker"
    PATH="$PATH:$work/bin"
fi
python=.venv/bin/python
if [[ ! -x "$python" ]]; then python=python3; fi
if ! "$python" -c 'import dreamference, pytest' 2>/dev/null; then
    python3 -m venv "$work/venv" &&
        "$work/venv/bin/pip" install --quiet -e '.[dev,sdk]' pytest
    python="$work/venv/bin/python"
fi
workers=()
if "$python" -c 'import xdist' 2>/dev/null; then workers=(-n 4); fi
if "$python" -m pytest -q -p no:cacheprovider ${workers[@]+"${workers[@]}"} tests/test_usage_counting.py; then
    result=PASS
    rc=0
fi
printf 'RUN-RESULT issue=2242 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$platform" "$head"
exit "$rc"
