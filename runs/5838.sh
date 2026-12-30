#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
set -eu
source "$(dirname "$0")/common.bash"
start_run 5838 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO/ragon-rs/desk"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"}
cargo test -j 4 --lib add::tests::local_wheel_filename_and_metadata_casing_are_consistent \
    -- --exact > "$RUN_EVIDENCE/5838-cargo.log" 2>&1 ||
    { tail -n 25 "$RUN_EVIDENCE/5838-cargo.log"; exit 1; }
grep -q '^test result: ok\. 1 passed; 0 failed;' "$RUN_EVIDENCE/5838-cargo.log"
finish_run
