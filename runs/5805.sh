#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: a refused metrics POST is carried to the next delivery of the same generation.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5805 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 RUSTC_WRAPPER=
copy_source ragon-rs/log ragon-rs/airgapped ragon-rs/telemetry-export ragon-rs/telemetry-store ragon-rs/vectors || exit 1
name=recovered_collector_receives_pending_cumulative_snapshot
(cd "$fixture/source/ragon-rs/telemetry-export" && cargo test --test generation "$name" -- --exact) 2>&1 | tee "$RUN_EVIDENCE/${name##*::}.log"
expect_cargo_pass "$RUN_EVIDENCE/${name##*::}.log" "$name" || exit 1
finish_run
