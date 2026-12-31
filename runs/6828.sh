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
    -j "${CARGO_BUILD_JOBS:-4}" --lib --test job_drills -- a_job_ends_with a_settled_job 2>&1 | tee "$log"
for name in a_job_ends_with_its_killed_runner_and_stays_as_the_next_runner_settled_it \
    job_exec::tests::a_settled_job_stays_as_it_was_settled; do
    grep -Fxq "test $name ... ok" "$log"
done
finish_run
