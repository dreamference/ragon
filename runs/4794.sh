#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=cargo,python3.11
# covers: ragon-admin web public unlock clears a lockout of the running page.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4794 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 1 tests/test_remote_public_web_cli.py::test_unlock_leaves_the_request_the_sign_in_reads
rm -- ragon-rs/Cargo.toml
cargo test --manifest-path ragon-rs/web/Cargo.toml --test public_signin -j "${CARGO_BUILD_JOBS:-4}" \
    unlock_lifts_a_lockout_at_the_next_sign_in -- --exact 2>&1 | tee "$RUN_EVIDENCE/4794.log"
expect_cargo_pass "$RUN_EVIDENCE/4794.log" unlock_lifts_a_lockout_at_the_next_sign_in
finish_run
