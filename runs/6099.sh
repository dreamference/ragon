#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac,windows scope=shared
set -eu

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
receipt() {
    rc=$?
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6099 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
"${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider \
    tests/test_file_lock.py::test_file_lock_windows_wait_retries_after_crt_timeout
