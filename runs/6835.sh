#!/usr/bin/env bash
# Tracker #6835: a job lock left by a dead process lets one writer in at a time.
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6835 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-rs/{supervisor,node-package,airgapped,log,safegit,telemetry-store,vectors} |
    tar -xf - -C "$fixture/source"
cd "$fixture/source"
log="$RUN_EVIDENCE/dead-lock.log"
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --manifest-path ragon-rs/supervisor/Cargo.toml \
    -j "${CARGO_BUILD_JOBS:-4}" --lib -- a_lock_left_by a_change_and_an_earlier \
    a_stale_lock_that an_earlier_version_does a_change_goes_on 2>&1 | tee "$log"
for name in jobs::tests::a_lock_left_by_a_dead_process_lets_one_writer_in_at_a_time \
    jobs::tests::a_stale_lock_that_an_earlier_version_took_over_is_not_removed \
    jobs::tests::an_earlier_version_does_not_remove_the_lock_of_a_change \
    jobs::tests::a_change_goes_on_at_once_after_a_process_died_in_one \
    jobs::tests::a_change_and_an_earlier_version_keep_each_other_out; do
    grep -Fxq "test $name ... ok" "$log"
done
finish_run
