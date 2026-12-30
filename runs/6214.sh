#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=pytest,python3.11,git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6214 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp "$fixture/tests" \
    tests/test_night_shift.py::test_a_staging_error_fails_before_acceptance_and_keeps_edits
export_codex
cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
name=night_run::tests::an_attempt_whose_staging_fails_is_not_a_candidate_and_names_the_error
cargo test --release -p ragon-launcher --lib -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/rust.log"
expect_cargo_pass "$RUN_EVIDENCE/rust.log" "$name"
finish_run
