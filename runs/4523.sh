#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none
# `server stop` reports a container that docker refused to stop: the model server (#4026) and the
# diffusion sidecar. It does not prove the Mac install, uninstall and --launchd gaps of the package
# #4523 (#3246, #3251, #3279), so a PASS does not close that package.
# The tests stand in for docker; RUN_PYTHON or PYTHON names the interpreter.
set -uo pipefail
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)} || exit 1
cd "$repo" || exit 1
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null)}
head=${head:-unknown}
case $(uname -s) in
Darwin*) default_platform=mac ;;
*) default_platform=linux ;;
esac
platform=${RUN_PLATFORM:-$default_platform}
python=${RUN_PYTHON:-${PYTHON:-python3}}
fixture=$(mktemp -d) || exit 1
trap 'rm -rf -- "$fixture"' EXIT
result=PASS
if ! HOME="$fixture" PYTHONPATH="$repo" "$python" -m pytest -q -p no:cacheprovider --basetemp="$fixture/tmp" tests/test_server_stop_refusal.py >"$fixture/log" 2>&1 ||
    ! grep -Eq '^[1-9][0-9]* passed' "$fixture/log"; then
    cat "$fixture/log"
    result=FAIL
fi
printf 'RUN-RESULT issue=4523 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
