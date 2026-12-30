#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=platform-specific kit=none
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=5755 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
if [ -z "${RUN_PLATFORM:-}" ]; then
    case "$(uname -s)" in
        Linux) platform=linux ;;
        Darwin) platform=mac ;;
        MINGW*|MSYS*|CYGWIN*) platform=windows ;;
        *) exit 1 ;;
    esac
fi

if [ "$platform" != linux ] || [ "$(uname -s)" != Linux ]; then
    printf '%s\n' 'This proof requires a Linux cluster primary.'
    exit 1
fi

fixture=$(mktemp -d)
python=${RUN_PYTHON:-}
if [ -z "$python" ]; then
    python3 -m venv "$fixture/venv"
    python=$fixture/venv/bin/python
    if [ ! -x "$python" ]; then python=$fixture/venv/Scripts/python.exe; fi
    "$python" -m pip install --quiet -e "$repo[dev,sdk]" pytest Markdown
fi
cd "$repo"
if ! "$python" -m pytest -q -p no:cacheprovider --basetemp "$fixture/pytest" \
    tests/test_front_door_gate.py::test_measured_seat_cap_without_engine_capacity_metric > "$fixture/check.log" 2>&1; then
    tail -n 25 "$fixture/check.log"
    exit 1
fi
tail -n 5 "$fixture/check.log"
grep -Eq '^2 passed in ' "$fixture/check.log"
