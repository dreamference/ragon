#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none
# The test exercises the regression with its own fixture.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6954 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
copy_source ragon-rs
cat >"$fixture/source/ragon-rs/Cargo.toml" <<'TOML'
[workspace]
members = ["browser"]
resolver = "3"
[workspace.package]
version = "0.1.0"
edition = "2024"
TOML
test_name=ext_broker::tests::a_dead_socket_inherited_across_a_fork_is_still_stale_and_replaced
cargo test --manifest-path "$fixture/source/ragon-rs/Cargo.toml" --jobs "${CARGO_BUILD_JOBS:-4}" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -p ragon-browser --lib "$test_name" -- --exact \
    | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" "$test_name"
finish_run
