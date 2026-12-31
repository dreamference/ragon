#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6580 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $RUN_PLATFORM == mac && $(uname -s) == Darwin ]]

copy_source ragon-rs/update-rollback ragon-rs/watchdog/src/mac_acl.rs
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 RUSTC_WRAPPER=
name=version_file::tests::replacing_an_existing_version_file_can_find_chown
log="$RUN_EVIDENCE/version-file.log"
cargo test --manifest-path "$fixture/source/ragon-rs/update-rollback/Cargo.toml" \
    -j 4 --lib "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
