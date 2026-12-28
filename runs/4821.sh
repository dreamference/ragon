#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=pytest,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4821 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q \
    tests/test_cli_model_commands.py::test_main_model_inspect_runs_sample_prompts_and_reports_launch \
    tests/test_cli_model_commands.py::test_main_model_inspect_sends_no_credential_without_a_local_key
finish_run
