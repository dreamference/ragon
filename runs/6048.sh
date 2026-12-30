#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6048 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cp -R "$RUN_REPO/ragon-rs/"{watchdog,airgapped,node-monitor,update-rollback,log,monitor,safegit,telemetry-store,node-locator,vectors} "$fixture/"
test=repair_tests::the_group_follows_the_web_server_across_a_restart_of_the_watchdog
cargo test --manifest-path "$fixture/watchdog/Cargo.toml" --lib "$test" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$test"
finish_run
