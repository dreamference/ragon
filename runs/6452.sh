#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux scope=platform-specific kit=none tools=git,cargo,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6452 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
export_codex
cd "$fixture/source"
prepare_run_python
run_pytest 1 tests/test_model_gate.py::test_rewriting_gate_identity_reports_the_repair
cd "$fixture/src/codex-rs"
name=doctor_reports_a_stale_model_gate_identity
cargo test --release -p ragon-launcher --test launcher_entry -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/doctor.log"
expect_cargo_pass "$RUN_EVIDENCE/doctor.log" "$name"
finish_run
