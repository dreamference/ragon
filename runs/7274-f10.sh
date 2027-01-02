#!/usr/bin/env bash
# est_minutes=2
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
if "${PYTHON:-python3}" -m pytest -q tests/test_build_store.py tests/test_build_store_more.py; then
    result=PASS
fi
echo "RUN-RESULT issue=7274 result=$result platform=$platform head=$head needs=none"
[[ $result == PASS ]]
