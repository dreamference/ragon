#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=git,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5567 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" ]] || exit 1
suite=tests/test_codex_branded_builder.py
run_pytest 11 "$suite::test_the_patch_count_equals_the_record" \
    "$suite::test_codex_patches_rejects_unexpected_files" \
    "$suite::test_a_raise_needs_a_new_approval_line" "$suite::test_the_patches_stay_small"
finish_run
