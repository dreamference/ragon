#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd -P)
cd "$root"
head=$(git rev-parse HEAD)
result=FAIL
finish() {
    printf 'RUN-RESULT issue=7274 result=%s platform=linux head=%s needs=none\n' "$result" "$head"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT

"${RUN_PYTHON:-python3}" -m pytest -q tests/test_sidecar_conformance.py \
    -k 'one_refusing_engine or night_names_every or night_keeps_unconfirmed or night_records_the_healthy or night_interrupted or night_connection or recorded_search_still'
result=PASS
