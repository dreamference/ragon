#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,python3.11,pytest
set -euo pipefail

result=FAIL
head=unknown
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
finish() {
    printf 'RUN-RESULT issue=6316 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ "$result" == PASS ]] && exit 0
    exit 1
}
trap finish EXIT
trap 'exit 1' HUP INT TERM

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=$(git -C "$repo" rev-parse HEAD)
[[ "${RUN_ISSUE:-6316}" == 6316 && "${RUN_HEAD:-$head}" == "$head" ]]
cd "$repo"
"${RUN_PYTHON:-python3}" -m pytest -q tests/test_web_canvas.py
result=PASS
