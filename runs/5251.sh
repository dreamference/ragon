#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none tools=cargo,python3.11
# covers: both sides of a pairing in temporary homes, and the launcher's words; no network, no SSH.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5251 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 2 tests/test_pairing_requests.py::test_a_machine_the_primary_does_not_find_is_not_told_of_a_failed_login
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
copy_source ragon-rs
rm -f "$fixture/source/ragon-rs/Cargo.toml" # its workspace is the launcher's
name=pairing_request::tests::a_machine_the_primary_does_not_find_is_not_told_of_a_failed_login
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/remote-node/Cargo.toml" --lib "$name" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$name"
finish_run
