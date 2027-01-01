#!/usr/bin/env bash
# Tracker #6828: a job ends with its killed runner and stays as the next runner settled it.
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=cargo,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6828 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-rs/{supervisor,node-package,airgapped,log,safegit,telemetry-store,vectors} |
    tar -xf - -C "$fixture/source"
cd "$fixture/source"
log="$RUN_EVIDENCE/orphan.log"
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --manifest-path ragon-rs/supervisor/Cargo.toml \
    -j "${CARGO_BUILD_JOBS:-4}" --lib --test job_drills -- \
    a_job_ends_with a_job_whose_runner a_settled_job a_job_settled a_command_is_not_started \
    a_job_that_waits a_job_cancelled_during 2>&1 | tee "$log"
for name in a_job_ends_with_its_killed_runner_and_stays_as_the_next_runner_settled_it \
    a_job_ends_with_its_killed_runner_when_no_stop_file_can_be_written \
    a_job_whose_runner_is_gone_at_its_start_stays_queued \
    a_job_that_waits_for_git_in_its_setup_ends_with_its_killed_runner \
    a_job_that_waits_for_git_in_its_commit_ends_with_its_killed_runner \
    job_exec::tests::a_job_settled_before_its_refusal_stays_as_it_was_settled \
    job_exec::tests::a_job_cancelled_during_its_setup_says_that_it_was_cancelled \
    job_exec::tests::a_settled_job_stays_as_it_was_settled \
    job_exec::tests::a_job_settled_during_its_setup_starts_no_command \
    job_exec::tests::a_command_is_not_started_after_the_stop; do
    grep -Fxq "test $name ... ok" "$log"
done
finish_run
