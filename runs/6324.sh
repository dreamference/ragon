#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific kit=none tools=python3.11
# A Mac sidecar is told its cap and stops past it; the footprint is a stand-in.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6324 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
# The footprint reading itself runs on a Mac only.
if [[ $(uname -s) == Darwin ]]; then
    run_pytest 11 tests/test_footprint_watchdog.py
else
    run_pytest 10 tests/test_footprint_watchdog.py \
        --deselect tests/test_footprint_watchdog.py::test_a_mac_reads_its_own_footprint
fi
finish_run
