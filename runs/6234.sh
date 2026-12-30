#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared tools=cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6234 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs contracts dreamference tests pyproject.toml
cd "$fixture/source"
prepare_run_python Markdown
run_pytest 1 tests/test_admin_audit.py::test_a_cut_character_does_not_hide_the_other_lines
rm -f ragon-rs/Cargo.toml
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
test_name=admin::native_runner::tests::audit_reads_the_good_rows_around_a_cut_character
cargo test --manifest-path ragon-rs/web/Cargo.toml -j 8 --lib "$test_name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$test_name"
finish_run
