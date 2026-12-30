#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific kit=none tools=python3.11,pytest,pwsh
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6310 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
cd "$RUN_REPO"
RAGON_REQUIRE_PWSH=1 "$RUN_PYTHON" -m pytest -q tests/test_windows_engine_workflow.py \
    -k 'test_packaging_fails_without_the_graphics_memory_program or test_a_dry_run_can_pack_an_older_engine_without_the_graphics_memory_program or test_the_zip_has_the_program_that_sets_the_graphics_memory'
finish_run
