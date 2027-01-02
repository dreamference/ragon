#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3
set -euo pipefail

root=$(cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
head=$(git rev-parse HEAD)
result=FAIL
trap 'printf "RUN-RESULT issue=7275 result=%s platform=linux head=%s needs=none\n" "$result" "$head"' EXIT

if "${PYTHON:-python3}" -m pytest -q -p no:cacheprovider tests/test_outside_copies_job.py tests/test_outside_copies.py; then
    result=PASS
    exit 0
fi
exit 1
