#!/usr/bin/env bash
# est_minutes=1 needs=none
# Bug #6831: the tests make their own fixtures in temporary folders; no person is involved.
set -u
root=$(cd "$(dirname "$0")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
py=$root/.venv/bin/python; [ -x "$py" ] || py=python3
if "${PYTHON:-$py}" -m pytest "$root/tests/test_rollback_full_disk.py" -q -p no:cacheprovider; then result=PASS; code=0; else result=FAIL; code=1; fi
echo "RUN-RESULT issue=6831 result=$result platform=$platform head=$head needs=none"
exit $code
