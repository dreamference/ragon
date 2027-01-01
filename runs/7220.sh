#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=git,cargo,python3,ragon-admin
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7220 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$RUN_REPO/codex-tests/proof.bash"

run_codex_proof <<'GROUPS'
failed-writes	4	(binary_id(codex-apply-patch::all) & test(=suite::failed_write::test_failed_write_that_changed_nothing_keeps_delta_exact)) | (binary_id(codex-apply-patch::all) & test(=suite::failed_write::test_failed_write_that_wrote_a_part_returns_inexact_delta)) | (binary_id(codex-apply-patch::all) & test(=suite::failed_write::test_failed_write_with_unreadable_file_returns_inexact_delta)) | (binary_id(codex-apply-patch::all) & test(=suite::same_file::a_move_whose_write_fails_half_way_keeps_the_source))
GROUPS
finish_run
