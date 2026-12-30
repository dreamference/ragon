#!/usr/bin/env bash
# est_minutes=3 needs=none
# The pytest fixtures create temporary repositories and stand-in model servers.
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=5097 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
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

python=${RUN_PYTHON:-}
if [ -z "$python" ]; then
    fixture=$(mktemp -d)
    python3 -m venv "$fixture/venv"
    python="$fixture/venv/bin/python"
    if [ "$platform" = windows ]; then python="$fixture/venv/Scripts/python.exe"; fi
    "$python" -m pip install --quiet -e "$repo[dev,sdk]" pytest Markdown
fi

cd "$repo"
unset PYTEST_ADDOPTS
"$python" -m pytest -q --runxfail \
    tests/test_night_shift.py::test_admission_refreshes_replicas_that_wake_during_the_idle_wait \
    tests/test_night_shift.py::test_a_lane_still_in_use_gets_no_task_while_the_idle_one_takes_them \
    tests/test_night_shift.py::test_refused_admission_does_not_announce_replica_use
