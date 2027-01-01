#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5837 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
prepare_run_python
run_pytest 10 tests/test_admin_settings.py -k 'legacy_draft_depth_and_off_match_effective_launch or depth_the_launch_refuses or blank_draft_depth_help or saved_zero_does_not_launch_a_recipe_drafter'
finish_run
