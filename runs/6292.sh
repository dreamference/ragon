#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: a thread move stopped by Ctrl-C during the removal restores the owner's home; one that is killed there is finished by a second run, or undone with --restore; the backup and manifest are synced first; reruns keep owner-claimed leftovers and finish older rollouts; moves serialize even for a new destination.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6292 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 15 tests/test_accounts_thread_move.py \
    -k "ctrl_c_during_the_removal or finished_by_a_second_run or keeps_what_the_root_does_not_hold or on_the_disk_before_anything or one_at_a_time or link_at_the_locks_name or older_recorded_rollout or leftovers_claimed_by_the_owner or same_missing_destination"
finish_run
