#!/usr/bin/env bash
# est_minutes=3
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
if "${PYTHON:-python3}" -m pytest -v \
    tests/test_certificate_clock_node.py \
    tests/test_certificate_airgapped.py \
    tests/test_install_node_upgrade_e2e.py; then
    result=PASS
fi
printf 'RUN-RESULT issue=7206 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
test "$result" = PASS
