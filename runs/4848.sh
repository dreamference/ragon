#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=cargo
# A scan says when it could not read a changed file, and only then.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4848 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
source "$RUN_REPO/runs/index-proof.bash" || exit 1
prepare_index || exit 1
prove_index unreadable_changed_file_reports_partial_scan --test router || exit 1
prove_index a_file_replaced_by_a_directory_is_counted_as_deleted --test router || exit 1
prove_index textscan::tests::missing_candidates_do_not_make_a_scan_partial --lib || exit 1
prove_index changed::tests::a_stamped_child_of_a_replaced_directory_is_deleted --lib || exit 1
finish_run
