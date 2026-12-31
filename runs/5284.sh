#!/usr/bin/env bash
# Run script of #5284: the two-box scenario reads a routing log whose last line is half written.
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3
#   bash runs/5284.sh      PYTHON names the interpreter with the test tools
set -u
cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=$(git rev-parse HEAD)
result=FAIL
test=test_routing_log_keeps_complete_rows_when_the_last_row_is_still_being_written
log="$("${PYTHON:-python3}" -m pytest -v -p no:cacheprovider "tests/test_frontdoor_two_box.py::$test" 2>&1)" && status=0 || status=1
printf '%s\n' "$log" | tail -n 20
case "$status $log" in "0 "*"$test PASSED"*) result=PASS ;; esac
printf 'RUN-RESULT issue=5284 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
