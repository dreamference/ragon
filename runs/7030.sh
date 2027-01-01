#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3
# Run script for #7030: the Signal register tests judge a command that refuses before it reads its answers.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7030 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
# The launcher manifest belongs to the patched workspace, outside this standalone test.
rm -- "$fixture/source/ragon-rs/Cargo.toml"
name=removal_rejects_an_overlapping_setup_or_remove
log="$RUN_EVIDENCE/signal.log"
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo test --manifest-path "$fixture/source/ragon-rs/signal/Cargo.toml" \
    -j "${CARGO_BUILD_JOBS:-4}" --test register_terminal "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
