#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
# A server on this machine passes the readiness check while it requires sign-in.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6160 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
copy_source dreamference tests ragon-rs/tests/fixtures/node_key_lines.json || exit 1
prepare_run_python Pillow 'tzlocal>=5.0' || exit 1
cd "$fixture/source"
run_pytest 1 tests/test_model_gate_auth.py::test_readiness_check_succeeds_with_sign_in_required
finish_run
