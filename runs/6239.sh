#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark scope=shared kit=none tools=git,python3,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6239 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source . || exit 1
cd "$fixture/source" || exit 1
prepare_run_python pypdfium2 pdfplumber reportlab || exit 1
run_pytest 1 tests/test_desk_env.py::test_an_explicit_cap_on_macos_is_refused_or_announced || exit 1
copy_source ragon-rs/desk ragon-rs/safegit ragon-rs/airgapped || exit 1
cd "$fixture/source/ragon-rs/desk" || exit 1
export CARGO_INCREMENTAL=0
name=setup::cap_line_tests::the_cap_line_says_that_macos_cannot_enforce_it
cargo test --lib -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$name" || exit 1
finish_run
