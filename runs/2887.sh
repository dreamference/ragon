#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific kit=none
set -u
root=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)} || exit 1
cd "$root" || exit 1
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null)}
head=${head:-unknown}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
fixture=$(mktemp -d) || exit 1
trap 'rm -rf -- "$fixture"' EXIT
runner=${RUN_PYTHON:-${PYTHON:-}}
if [[ -z $runner ]]; then
    runner=python3
    [[ -x "$root/.venv/bin/python" ]] && runner="$root/.venv/bin/python"
fi
if HOME="$fixture" PYTHONPATH="$root" "$runner" -m pytest -q -p no:cacheprovider --basetemp="$fixture/tmp" \
    tests/test_psi_watchdog_stop.py >"$fixture/log" 2>&1 &&
    grep -Eq '^[1-9][0-9]* passed' "$fixture/log" &&
    ! grep -q 'skipped' "$fixture/log"; then
    result=PASS
    rc=0
else
    cat "$fixture/log"
    result=FAIL
    rc=1
fi
printf 'RUN-RESULT issue=2887 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$rc"
