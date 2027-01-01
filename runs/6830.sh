#!/usr/bin/env bash
# Tracker #6830: a job killed while its worktree is removed keeps its committed result.
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=cargo,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6830 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-rs/{supervisor,node-package,airgapped,log,safegit,telemetry-store,vectors} |
    tar -xf - -C "$fixture/source"
cd "$fixture/source"
log="$RUN_EVIDENCE/killed-removal.log"
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --manifest-path ragon-rs/supervisor/Cargo.toml \
    -j "${CARGO_BUILD_JOBS:-4}" --lib --test job_drills -- \
    a_job_killed_while a_job_that_is_done an_unreadable_record a_stop_before_the_end a_limit_after_the a_memory_cap_heard 2>&1 | tee "$log"
for name in a_job_killed_while_its_worktree_is_removed_keeps_its_committed_result \
    a_job_that_is_done_stays_done_when_its_limit_passes_during_the_removal \
    job_exec::tests::an_unreadable_record_keeps_the_worktree \
    job_exec::tests::a_stop_before_the_end_is_recorded_counts_at_once \
    job_runner::tests::a_memory_cap_heard_of_after_the_exit_leaves_a_done_job_done \
    job_runner::tests::a_limit_after_the_recorded_end_changes_nothing_in_it; do
    grep -Fxq "test $name ... ok" "$log"
done
finish_run
