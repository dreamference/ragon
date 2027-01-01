#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared
set -eu

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
receipt() {
    result=FAIL
    if [ "$1" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6522 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$result" = FAIL ]; then exit 1; fi
}
trap 'receipt "$?"' EXIT

cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
"${RUN_PYTHON:-python3}" -m pytest -q \
    tests/test_accounts_admin.py::test_accounts_admin_reports_ascii_username_requirement
