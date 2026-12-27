#!/usr/bin/env bash
# est_minutes=1
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
result=FAIL
status=1
if python -m pytest -q tests/test_site_assistant.py -k test_telugu_hardware_quote; then
    result=PASS
    status=0
fi
printf 'RUN-RESULT issue=2856 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
exit "$status"
