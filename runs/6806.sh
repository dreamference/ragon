#!/usr/bin/env bash
# Tracker #6806: `node run` brings back a job that itself exits 255, says so when a job never started,
# and still leaves a job alone whose connection was lost. An ssh stand-in, real git and bubblewrap.
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3,git,bwrap
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6806 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
export RAGON_REQUIRE_NODE_JOB_SANDBOX=1
run_pytest 5 \
    tests/test_node_run_through_serve_job.py::test_node_run_brings_back_a_job_that_itself_exits_255 \
    tests/test_node_run_through_serve_job.py::test_node_run_says_that_a_job_the_node_never_got_did_not_start \
    tests/test_node_run_through_serve_job.py::test_node_fetch_recovers_the_branch_and_output_after_ssh_disconnect
finish_run
