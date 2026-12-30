#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4661 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts dreamference
# The web crate can run without the launcher or the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
test_name=admin::native_runner::tests::admin_setters_refuse_invalid_state_without_changing_its_bytes
cd "$fixture/source"
cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --lib "$test_name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/web.log"
expect_cargo_pass "$RUN_EVIDENCE/web.log" "$test_name" || exit 1
finish_run
