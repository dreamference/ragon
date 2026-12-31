#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac,spark scope=shared kit=none
set -u
root=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)} || exit 1
cd "$root" || exit 1
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null)}
head=${head:-unknown}
case "$(uname -s)" in
    Darwin) platform=mac ;;
    *) platform=linux ;;
esac
platform=${RUN_PLATFORM:-$platform}
fixture=$(mktemp -d) || exit 1
trap 'rm -rf -- "$fixture"' EXIT
runner=${RUN_PYTHON:-${PYTHON:-}}
if [[ -z $runner ]]; then
    runner=python3
    [[ -x "$root/.venv/bin/python" ]] && runner="$root/.venv/bin/python"
fi
if HOME="$fixture" PYTHONPATH="$root" "$runner" -m pytest -q -p no:cacheprovider --basetemp="$fixture/tmp" \
    tests/test_server_renamed_container.py tests/test_server_stop_refusal.py >"$fixture/log" 2>&1 &&
    grep -Eq '^[1-9][0-9]* passed' "$fixture/log"; then
    result=PASS
    rc=0
else
    cat "$fixture/log"
    result=FAIL
    rc=1
fi
printf 'RUN-RESULT issue=4249 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$rc"
