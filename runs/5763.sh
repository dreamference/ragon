#!/usr/bin/env bash
# est_minutes=2 needs=none
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=5763 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
if [ -z "${RUN_PLATFORM:-}" ]; then
    platform=$(uname -s | tr '[:upper:]' '[:lower:]')
fi
ragon=${RUN_RAGON:-$(command -v ragon)}
test -x "$ragon"
python=${RUN_PYTHON:-"$repo/.venv/bin/python"}
if [ ! -x "$python" ]; then
    fixture=$(mktemp -d)
    python3 -m venv "$fixture/venv"
    python="$fixture/venv/bin/python"
    "$python" -m pip install -q -e "$repo[dev,sdk]" pytest Markdown
fi
cd "$repo"
RAGON_NIGHT_REAL_BIN="$ragon" TZ=UTC "$python" -m pytest -q \
    tests/test_night_shift_recurring.py::test_manual_night_round_queues_due_automation_template_once
