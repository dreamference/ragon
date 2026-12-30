#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac,spark scope=shared kit=none hosted=true tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5091 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q \
    tests/test_remote_relay_certificate.py::test_an_address_listing_not_known_to_be_whole_changes_nothing \
    tests/test_remote_relay_certificate.py::test_hooks_rejects_an_incomplete_record_listing
finish_run
