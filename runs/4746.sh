#!/usr/bin/env bash
# est_minutes=1
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
result=FAIL
if python3 -m pytest -q tests/test_node.py::test_fetch_acknowledges_only_complete_results \
    tests/test_node.py::test_received_file_count_uses_final_extracted_names; then
    result=PASS
fi
printf 'RUN-RESULT issue=4746 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
[[ $result == PASS ]]
