#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
set -eu
cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
result=FAIL
finish() {
    printf 'RUN-RESULT issue=6194 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]]
}
trap finish EXIT
if "${RUN_PYTHON:-python3}" -m pytest -q \
    tests/test_logging_writer.py::test_logs_prune_removes_oldest_closed_archives_across_components \
    tests/test_logging_writer.py::test_diag_and_server_start_prune_closed_logs \
    tests/test_logging_writer.py::test_logs_prune_says_when_live_logs_stay_over_budget; then
    result=PASS
else
    exit 1
fi
