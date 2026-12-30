#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared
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
ragon=${RUN_RAGON:-$(command -v ragon || true)}
if [ ! -x "$ragon" ]; then echo "no built ragon: set RUN_RAGON" >&2; exit 1; fi
python=${RUN_PYTHON:-"$repo/.venv/bin/python"}
if [ ! -x "$python" ]; then
    fixture=$(mktemp -d)
    python3 -m venv "$fixture/venv"
    python="$fixture/venv/bin/python"
    "$python" -m pip install -q -e "$repo[dev,sdk]" pytest Markdown
fi
cd "$repo"
# No TZ override: the launcher takes its zone from the system (/etc/localtime), not from TZ.
out=$(RAGON_NIGHT_REAL_BIN="$ragon" "$python" -m pytest -q -p no:cacheprovider -rs \
    tests/test_night_shift_recurring.py::test_manual_night_round_queues_due_automation_template_once 2>&1) || {
    printf '%s\n' "$out"; exit 1; }
printf '%s\n' "$out"
# A skip is no proof.
printf '%s\n' "$out" | grep -Eq '^1 passed[ ,]'
