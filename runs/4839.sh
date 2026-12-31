#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=python3.11,git
# #4839: the patch kept from a best-of-n attempt gives back a file's exact bytes (Latin-1 text, CRLF lines).
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=4839
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4839 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 1 tests/test_night_shift_best_of_n.py::test_kept_attempt_patch_applies_without_changing_file_bytes
finish_run
