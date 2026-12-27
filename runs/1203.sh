#!/usr/bin/env bash
# est_minutes=2
set -u
root=$(cd "$(dirname "$0")/.." && pwd) || exit 1
head=$(git -C "$root" rev-parse HEAD) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
finish() {
    printf 'RUN-RESULT issue=1203 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
}
trap finish EXIT
[[ "$platform" == linux ]] || exit 1
cd "$root" || exit 1
interpreter=${PYTHON:-python3}
if [[ -z ${PYTHON:-} && -x .venv/bin/python ]]; then
    interpreter=.venv/bin/python
fi
"$interpreter" -m pytest -q \
    tests/test_node_emergency.py::test_returning_primary_keeps_accounts_closed_after_emergency_promotion \
    tests/test_node_emergency.py::test_nightly_backup_allows_an_unattended_primary_restart \
    tests/test_node_emergency.py::test_reachable_later_promotion_closes_the_running_writer \
    tests/test_node_emergency.py::test_unverified_promotion_keeps_the_writer_open || exit 1
result=PASS
