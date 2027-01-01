#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac,spark scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7043 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python 'tokenizers==0.23.3' || exit 1
copy_source --exclude=./.git --exclude=./.venv . || exit 1
cd "$fixture/source"
run_pytest 1 tests/test_advisor_real.py::test_refusal_releases_the_slot_before_the_response
finish_run
