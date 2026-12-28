#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
# Exercise node list and status against saved push records and fixture advertisements.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5270 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
copy_source dreamference tests || exit 1
prepare_run_python Pillow || exit 1
cd "$fixture/source"
run_pytest 2 tests/test_node.py::test_status_accepts_the_listed_name_of_a_node_pushed_by_address
finish_run
