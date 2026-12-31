#!/usr/bin/env bash
# Tracker #6826 exercises partial Docker timeout output and a silent agent-test timeout.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6826 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 2 \
    tests/test_swe_bench_docker.py::test_a_docker_timeout_decodes_partial_output \
    tests/test_swe_bench_multilingual.py::test_the_agent_check_notes_a_silent_test_command_timeout
finish_run
