#!/usr/bin/env bash
# Verify that a local model download repairs metadata the speech boot check refuses.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5460 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 1 tests/test_cli_sidecar_real_commands.py::test_whisper_fetch_repairs_nonempty_invalid_active_metadata
finish_run
