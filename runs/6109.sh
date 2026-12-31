#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 6109 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The workspace file names crates that only the Codex export has; this crate builds alone.
rm "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source/ragon-rs/automations-sched"
test_name=a_patch_with_null_clears_the_model_and_one_without_keeps_it
cargo test -j "${CARGO_BUILD_JOBS:-4}" --test api "$test_name" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/automations-patch.log"
expect_cargo_pass "$RUN_EVIDENCE/automations-patch.log" "$test_name"
finish_run
