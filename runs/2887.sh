#!/usr/bin/env bash
# est_minutes=2
# needs=none
set -u
root=$(cd "$(dirname "$0")/.." && pwd) || exit 1
cd "$root" || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
fixture=$(mktemp -d) || exit 1
trap 'rm -rf -- "$fixture"' EXIT
runner=${PYTHON:-python3}
if [[ -x .venv/bin/python && -z ${PYTHON:-} ]]; then runner=.venv/bin/python; fi
if HOME="$fixture" "$runner" -m pytest -q --basetemp="$fixture/tmp" tests/test_psi_watchdog_stop.py; then
    result=PASS
    rc=0
else
    result=FAIL
    rc=1
fi
printf 'RUN-RESULT issue=2887 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$rc"
