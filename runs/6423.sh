#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
result=FAIL
receipt() {
    printf 'RUN-RESULT issue=6423 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]] || exit 1
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
cd "$repo"
"${RUN_PYTHON:-python3}" -m pytest -q \
    tests/test_terminal_commands_doc.py::test_explicit_worktree_flag_explains_how_to_find_the_checkout
result=PASS
