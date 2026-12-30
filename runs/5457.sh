#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none
# The regression test sets up a local forge and an index whose destination becomes unwritable during open on Linux.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5457 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
copy_source ragon-rs
cat >"$fixture/source/ragon-rs/Cargo.toml" <<'TOML'
[workspace]
members = ["web"]
exclude = ["airgapped", "automations-sched", "safegit", "supervisor"]
resolver = "3"
[workspace.package]
version = "0.1.0"
edition = "2024"
TOML
test_name=chat_repos::tests::an_index_save_error_removes_the_unpublished_checkout
cargo test --manifest-path "$fixture/source/ragon-rs/Cargo.toml" --release --jobs "${CARGO_BUILD_JOBS:-4}" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" -p ragon-web-server --lib "$test_name" -- --exact \
    | tee "$RUN_EVIDENCE/test.log"
expect_cargo_pass "$RUN_EVIDENCE/test.log" "$test_name"
finish_run
