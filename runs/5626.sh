#!/usr/bin/env bash
# est_minutes=1
# needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
status=1
if [[ -n "${RAGON_LAUNCHER_TEST_BIN:-}" && -x "$RAGON_LAUNCHER_TEST_BIN" ]] &&
    "$RAGON_LAUNCHER_TEST_BIN" --exact node::tests::stopped_own_node_advice_matches_platform; then
    result=PASS
    status=0
fi
printf 'RUN-RESULT issue=5626 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$status"
