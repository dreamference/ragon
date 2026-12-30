#!/usr/bin/env bash
# est_minutes=1 needs=none
# The regression test supplies disposable installer fixtures.
set -u
root=$(cd "$(dirname "$0")/.." && pwd)
python=${PYTHON:-$root/.venv/bin/python}
[ -x "$python" ] || python=${PYTHON:-python3}
cd "$root" || exit 1

result=FAIL
status=1
if output=$("$python" -m pytest -q tests/test_release_install.py::test_failed_apt_simulation_does_not_report_no_system_updates 2>&1) &&
    grep -Eq '^1 passed([ ,]|$)' <<< "$output"; then
    result=PASS
    status=0
fi
printf '%s\n' "$output"
printf 'RUN-RESULT issue=4759 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$(uname -s)-$(uname -m)" "$(git rev-parse HEAD)"
exit "$status"
