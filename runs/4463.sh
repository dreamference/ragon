#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac,spark scope=shared kit=none
# Proof for #4463 on three stand-in nodes: the nightly backup reaches one other node, the first
# node goes away, nothing takes over by itself, and one command restores the forge there.
# RUN_PYTHON names a Python that has pytest; without it the checkout's own .venv is used.
set -u
export PYTHONDONTWRITEBYTECODE=1

root=$(cd "$(dirname "$0")/.." && pwd -P) || exit 1
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null)}
head=${head:-unknown}
case "$(uname -s)" in
    Darwin) platform=mac ;;
    *) platform=linux ;;
esac
platform=${RUN_PLATFORM:-$platform}
python=${RUN_PYTHON:-}
if [ -z "$python" ]; then
    python=python3
    [ -x "$root/.venv/bin/python" ] && python="$root/.venv/bin/python"
fi

result=FAIL
status=1
work=$(mktemp -d) || exit 1
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/home"
# "1 passed" is checked too: a run that collected nothing or skipped the test proves nothing.
if (cd "$root" && HOME="$work/home" PYTHONPATH="$root" "$python" -B -m pytest -q \
    -p no:cacheprovider --basetemp "$work/nodes" "tests/test_forge_three_nodes.py::test_the_backup_of_the_first_node_is_restored_on_the_node_that_holds_it") \
    >"$work/log" 2>&1 && grep -q '^1 passed' "$work/log"; then
    result=PASS
    status=0
fi
tail -n 30 "$work/log"

printf 'RUN-RESULT issue=4463 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$status"
