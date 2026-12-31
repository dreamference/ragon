#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=cargo
# Telegram starts and resumes polling when the air gap turns off.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6342 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs || exit 1
# The bridge crate beside its dependencies, without the launcher's workspace.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source/ragon-rs/chat"
for name in telegram_started_in_the_air_gap_begins_when_it_goes_off telegram_stops_polling_while_the_air_gap_is_on; do
    cargo test -j "${CARGO_BUILD_JOBS:-8}" --test telegram "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/$name.log" || exit 1
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name" || exit 1
done
finish_run
