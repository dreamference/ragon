#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared tools=cargo,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7200 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-rs/{supervisor,node-package,airgapped,log,safegit,telemetry-store,vectors} |
    tar -xf - -C "$fixture/source"
cd "$fixture/source"
name=jobs::tests::a_stale_lock_that_cannot_be_pinned_is_left_in_place
log="$RUN_EVIDENCE/record-lock.log"
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --manifest-path ragon-rs/supervisor/Cargo.toml \
    -j "${CARGO_BUILD_JOBS:-4}" --lib -- "$name" --exact 2>&1 | tee "$log"
grep -Fxq "test $name ... ok" "$log"
finish_run
