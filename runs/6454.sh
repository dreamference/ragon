#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none tools=cargo
# Proves the standalone supervisor's memory input with the stand-in engine.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6454 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-rs/{supervisor,node-package,airgapped,log,safegit,vectors} |
    tar -xf - -C "$fixture/source"
cd "$fixture/source"
log="$RUN_EVIDENCE/proof-memory.log"
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --manifest-path ragon-rs/supervisor/Cargo.toml \
    -j "${CARGO_BUILD_JOBS:-4}" --test sidecar_drills proof_memory_ 2>&1 | tee "$log"
for name in proof_memory_below_the_floor_sheds_a_running_sidecar \
    proof_memory_with_headroom_keeps_the_sidecar_running proof_memory_unset_uses_the_host_reading; do
    grep -Fxq "test $name ... ok" "$log"
done
finish_run
