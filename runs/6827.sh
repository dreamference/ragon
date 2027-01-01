#!/usr/bin/env bash
# Tracker #6827: the programs under a stopped step's shell have the whole grace.
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=none tools=cargo,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6827 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-rs/{supervisor,node-package,airgapped,log,safegit,telemetry-store,vectors} |
    tar -xf - -C "$fixture/source"
cd "$fixture/source"
log="$RUN_EVIDENCE/grace.log"
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --manifest-path ragon-rs/supervisor/Cargo.toml \
    -j "${CARGO_BUILD_JOBS:-4}" --lib --test job_drills -- \
    a_stopped_step_gives signals_no_group_whose_number a_stop_beside_the_end a_step_whose_wait a_step_that_cannot \
    a_job_that_cannot_be_waited 2>&1 | tee "$log"
for name in a_stopped_step_gives_the_programs_under_its_shell_the_grace \
    a_stop_beside_the_end_of_the_shell_gives_its_programs_the_grace \
    job_exec::tests::a_step_whose_wait_is_interrupted_goes_on \
    job_exec::tests::a_step_that_cannot_be_waited_for_is_ended \
    job_runner::tests::a_job_that_cannot_be_waited_for_is_killed \
    job_exec::tests::a_step_signals_no_group_whose_number_is_free_again \
    job_runner::tests::an_ended_job_signals_no_group_whose_number_is_free_again; do
    grep -Fxq "test $name ... ok" "$log"
done
finish_run
