#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared kit=none tools=cargo
set -eu
source "$(dirname "$0")/common.bash"
start_run 5869 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs/automations ragon-rs/vectors/automations
test_name=hourly_byminute_expansion_matches_the_preview
log="$RUN_EVIDENCE/test.log"
cargo test -j 4 --manifest-path "$fixture/source/ragon-rs/automations/Cargo.toml" --test automations \
    "$test_name" -- --exact > "$log" 2>&1
expect_cargo_pass "$log" "$test_name"
finish_run
