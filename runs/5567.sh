#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=git,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5567 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" ]] || exit 1
# A landing, a local run and a dispatched build have no base commit to name. The gate then reads the
# line's own history, so this needs a full clone: a shallow checkout fails.
unset RAGON_PATCH_BASE_REF
suite=tests/test_codex_branded_builder.py
run_pytest 31 "$suite::test_the_patch_count_equals_the_record" \
    "$suite::test_codex_patches_rejects_unexpected_files" \
    "$suite::test_a_raise_needs_a_new_approval_line" "$suite::test_the_patches_stay_small" \
    "$suite::test_the_patch_count_needs_no_base_ref" \
    "$suite::test_a_raise_is_refused_without_a_base_ref" \
    "$suite::test_a_raise_that_a_merge_brings_is_refused_without_a_base_ref" \
    "$suite::test_a_shallow_checkout_without_a_base_ref_fails" \
    "$suite::test_a_base_ref_that_cannot_be_read_still_fails" \
    "$suite::test_a_base_ref_does_not_make_a_retired_approval_new"
finish_run
