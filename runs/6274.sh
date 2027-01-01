#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
# covers: repairing damaged model blobs and plain snapshots, refusing unusable sources, disk preflight and offline reruns.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6274 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
"$RUN_PYTHON" -c 'import huggingface_hub, pytest, requests' 2>/dev/null || prepare_run_python huggingface_hub || exit 1
cd "$RUN_REPO"
tests=(
    tests/test_fleet_provision.py::test_a_rerun_fetches_a_partly_copied_model
    tests/test_fleet_provision.py::test_a_shown_snapshot_with_no_source_fails_copy_mode
    tests/test_fleet_provision.py::test_a_shown_snapshot_that_needs_repair_is_budgeted_before_copy
    tests/test_fleet_hub_fetch.py::test_a_directory_without_a_checkpoint_is_not_a_manifest
    tests/test_fleet_hub_fetch.py::test_a_shown_release_snapshot_with_no_source_fails_hf_mode
    tests/test_fleet_hub_fetch.py::test_a_verified_cache_needs_no_hub_or_copy
    tests/test_fleet_hub_fetch.py::test_hub_inventory_rejects_an_incomplete_download_without_a_sender
    tests/test_fleet_hub_fetch.py::test_a_file_that_differs_from_the_hub_is_sent_with_its_blob_and_checked_again
    tests/test_node_model_sync_native_probe.py::test_a_received_model_replaces_a_damaged_blob
    tests/test_node_model_sync_native_probe.py::test_a_received_plain_snapshot_replaces_a_damaged_file
    tests/test_fleet_hub_fetch.py::test_hf_source_compares_a_model_the_node_already_shows
)
"$RUN_PYTHON" -m pytest -q -rs -p no:cacheprovider "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
if grep -Eq '[0-9]+ (skipped|xfailed|deselected)' "$RUN_EVIDENCE/tests.log"; then exit 1; fi
finish_run
