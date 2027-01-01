#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=platform-specific
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
result=FAIL
receipt() {
    printf 'RUN-RESULT issue=7018 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]] || exit 1
}
trap receipt EXIT

# The test is skipped elsewhere, and a skip would read as a pass.
case $(uname -s) in
    Linux | Darwin) ;;
    *) exit 1 ;;
esac
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
cd "$repo"
"${RUN_PYTHON:-python3}" -m pytest -q \
    tests/test_windows_named_results.py::test_standalone_crates_get_temporary_data_directories
result=PASS
