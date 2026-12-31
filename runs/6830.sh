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
    -j "${CARGO_BUILD_JOBS:-4}" --test job_drills a_job_killed_while 2>&1 | tee "$log"
for name in a_job_killed_while_its_worktree_is_removed_keeps_its_committed_result; do
    grep -Fxq "test $name ... ok" "$log"
done
finish_run
