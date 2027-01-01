#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6991 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
export_codex
git -C "$fixture/src" apply "$RUN_REPO/codex-tests/patches/0075-tests-bound-auth-setup.patch"

cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false
export CARGO_PROFILE_CI_TEST_STRIP=debuginfo RUST_MIN_STACK=8388608
name=client::tests::client_setup_stops_when_credentials_keep_refreshing
cargo test --profile ci-test -p codex-core --lib -j "${RAGON_RUN_CARGO_JOBS:-4}" \
    -- "$name" --exact 2>&1 | tee "$RUN_EVIDENCE/client-setup.log"
expect_cargo_pass "$RUN_EVIDENCE/client-setup.log" "$name"
finish_run
