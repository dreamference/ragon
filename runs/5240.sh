#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,python3.11
# Verify the accepted probe batches and complete evidence-row coverage with local fixtures.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5240 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 107 \
    tests/test_node_gate_probes_amd.py \
    tests/test_node_gate_probes_mac.py \
    tests/test_node_gate_probes_long.py \
    tests/test_amd_linux_node_gate.py::test_every_required_evidence_row_has_a_probe
finish_run
