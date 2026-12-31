#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
# covers: a re-run of node provision fetches a partly copied model again, and a received model replaces a damaged blob.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6274 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
cd "$RUN_REPO"
tests=(
    tests/test_fleet_provision.py::test_a_rerun_fetches_a_partly_copied_model
    tests/test_node_model_sync_native_probe.py::test_a_received_model_replaces_a_damaged_blob
    tests/test_fleet_hub_fetch.py::test_hf_source_compares_a_model_the_node_already_shows
)
"$RUN_PYTHON" -m pytest -q -rs -p no:cacheprovider "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
if grep -Eq '[0-9]+ (skipped|xfailed|deselected)' "$RUN_EVIDENCE/tests.log"; then exit 1; fi
finish_run
