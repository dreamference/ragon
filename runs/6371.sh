#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
result=FAIL
receipt() {
    printf 'RUN-RESULT issue=6371 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]] || exit 1
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
cd "$repo"
"${RUN_PYTHON:-python3}" -m pytest -q \
    tests/test_admin_x15_results_1.py::test_node_status_decodes_paired_api_reply
result=PASS
