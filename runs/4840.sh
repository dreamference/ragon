#!/usr/bin/env bash
# est_minutes=2
# needs=none
set -u
root=$(cd "$(dirname "$0")/.." && pwd) || exit 1
head=$(git -C "$root" rev-parse HEAD) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
finish() {
    printf 'RUN-RESULT issue=4840 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
}
trap finish EXIT
cd "$root" || exit 1
interpreter=${PYTHON:-python3}
if [[ -z ${PYTHON:-} && -x .venv/bin/python ]]; then
    interpreter=.venv/bin/python
fi
"$interpreter" -m pytest -q \
    tests/test_night_shift_migrate.py::test_documented_default_window_matches_linux_night_status \
    tests/test_night_shift_migrate.py::test_legacy_enable_preserves_its_saved_window \
    tests/test_night_shift_migrate.py::test_enable_persists_the_effective_automation_window_and_keeps_best_of || exit 1
result=PASS
