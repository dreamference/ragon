#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared kit=none tools=cargo,python3
# covers: an idle engine with configured slots shows no running request; aged live readings are unknown.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5803 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 RUSTC_WRAPPER=
prepare_run_python || exit 1
(cd "$RUN_REPO" && run_pytest 1 tests/test_admin_exec.py::test_dashboard_uses_idle_activity_and_expires_live_metrics) || exit 1
copy_source ragon-rs || exit 1
rm "$fixture/source/ragon-rs/Cargo.toml"
name=metrics::tests::a_sample_uses_running_requests_even_with_configured_session_slots
(cd "$fixture/source/ragon-rs/node-monitor" && cargo test --lib "$name" -- --exact) 2>&1 | tee "$RUN_EVIDENCE/${name##*::}.log"
expect_cargo_pass "$RUN_EVIDENCE/${name##*::}.log" "$name" || exit 1
finish_run
