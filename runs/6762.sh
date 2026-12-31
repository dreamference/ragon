#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6762 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 1 tests/test_admin_x14_4.py::test_alerts_set_keeps_the_field_another_writer_saves_meanwhile
copy_source ragon-rs
# The parent launcher manifest inherits its settings from the exported workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
name=admin::native_runner::tests::alerts_set_keeps_the_field_another_writer_saves_meanwhile
cargo test --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib \
    "$name" -- --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$name"
finish_run
