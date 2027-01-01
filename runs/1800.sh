#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark scope=platform-specific kit=none tools=cargo,tar
# Prove the Linux engine peer policy and the monitor-owned telemetry writer.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 1800 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/telemetry-store ragon-rs/log ragon-rs/node-monitor \
    ragon-rs/monitor ragon-rs/node-locator ragon-rs/safegit ragon-rs/vectors
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0

test_name=kernel_uid_policy_on_all_eleven_endpoints
cargo test --manifest-path "$fixture/source/ragon-rs/telemetry-store/Cargo.toml" \
    --test receiver --jobs "${CARGO_BUILD_JOBS:-4}" -- --exact "$test_name" \
    2>&1 | tee "$RUN_EVIDENCE/policy.log"
expect_cargo_pass "$RUN_EVIDENCE/policy.log" "$test_name"

test_name=switching_off_drains_the_exact_accepted_records
cargo test --manifest-path "$fixture/source/ragon-rs/node-monitor/Cargo.toml" \
    --test telemetry_switch --jobs "${CARGO_BUILD_JOBS:-4}" -- --exact "$test_name" \
    2>&1 | tee "$RUN_EVIDENCE/writer.log"
expect_cargo_pass "$RUN_EVIDENCE/writer.log" "$test_name"
finish_run
