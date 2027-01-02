#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,pytest,node,c++
# P7's offline wheel and addon checks, Windows npm launcher layout, and client CI wiring.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5566 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
run_pytest 16 tests/test_binary_only_installs.py \
    'tests/test_ide_red_team_fixes.py::test_d13_the_job_installs_from_a_hashed_requirements_file_only[build-clients.yml-build-clients.txt]'
finish_run
