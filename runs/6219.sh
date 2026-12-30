#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6219 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs contracts dreamference
cd "$fixture/source"
rm -f ragon-rs/Cargo.toml
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
test_name=admin::tests::primary_listener_certificate_is_read_from_the_configured_home
cargo test --manifest-path ragon-rs/web/Cargo.toml -j 8 --lib "$test_name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$test_name"
finish_run
