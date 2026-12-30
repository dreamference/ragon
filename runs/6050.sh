#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
# One failed look at Docker's networks leaves the gate's bridges open, and the next look adds another.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6050 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
copy_source dreamference tests ragon-rs/tests/fixtures/node_key_lines.json || exit 1
prepare_run_python Pillow 'tzlocal>=5.0' || exit 1
cd "$fixture/source"
run_pytest 1 tests/test_port_claim.py::test_a_local_gate_retries_a_failed_network_enumeration
finish_run
