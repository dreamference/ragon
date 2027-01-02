#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11,pwsh
# covers: Windows engine and sidecar runtime provenance and notices using package fixtures.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6816 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

prepare_run_python || exit 1
cd "$RUN_REPO"
export RAGON_REQUIRE_PWSH=1
run_pytest 4 \
    tests/test_windows_engine_workflow.py::test_engine_zip_ships_the_microsoft_notice_for_pinned_runtime \
    tests/test_windows_engine_workflow.py::test_engine_packager_takes_runtime_from_toolset_redist \
    tests/test_windows_sidecars.py::test_sidecar_assembly_ships_the_microsoft_notice_for_runtime
finish_run
