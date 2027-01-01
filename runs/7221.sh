#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7221 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux

copy_source ragon-rs
cd "$fixture/source"
rm ragon-rs/Cargo.toml
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cargo test -j 4 --manifest-path ragon-rs/automations-sched/Cargo.toml \
    --test host an_automation_runner_that_dies_early_records_its_error -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/host.log"
expect_cargo_pass "$RUN_EVIDENCE/host.log" an_automation_runner_that_dies_early_records_its_error
finish_run
