#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared kit=none tools=cargo,npm
set -eu
source "$(dirname "$0")/common.bash"
start_run 6550 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs desktop/ui desktop/shared
# The launcher manifest is valid only inside the exported workspace.
rm -f "$fixture/source/ragon-rs/Cargo.toml"
test_name=monthly_ordinal_weekday_intersects_negative_month_days
log="$RUN_EVIDENCE/test.log"
cargo test --manifest-path "$fixture/source/ragon-rs/automations/Cargo.toml" --test automations \
    "$test_name" -- --exact > "$log" 2>&1
expect_cargo_pass "$log" "$test_name"
# The form's preview gives the same dates.
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/rrule.test.ts -t 'keeps only the month days' --reporter=json \
    --outputFile="$RUN_EVIDENCE/preview.json" > "$RUN_EVIDENCE/preview.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/preview.json" 1 'keeps only the month days'
finish_run
