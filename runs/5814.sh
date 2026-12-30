#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: the trace list and total follow the selected period; a root stored after the span cap stays in the detail.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5814 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 RUSTC_WRAPPER=
copy_source ragon-rs/log ragon-rs/vectors || exit 1
name=overview_filters_trace_rows_by_selected_period
(cd "$fixture/source/ragon-rs/log" && cargo test --test telemetry_view "$name" -- --exact) 2>&1 | tee "$RUN_EVIDENCE/${name##*::}.log"
expect_cargo_pass "$RUN_EVIDENCE/${name##*::}.log" "$name" || exit 1
name=detail_keeps_a_root_stored_after_the_span_cap
(cd "$fixture/source/ragon-rs/log" && cargo test --test telemetry_view "$name" -- --exact) 2>&1 | tee "$RUN_EVIDENCE/${name##*::}.log"
expect_cargo_pass "$RUN_EVIDENCE/${name##*::}.log" "$name" || exit 1
finish_run
