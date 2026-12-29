#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=docker,pytest,python3.11,ssh,ssh-keygen,openssl
# Proves push against a throwaway Linux sshd and retry notices in the unit test.
# The tests own their Docker resources. This proof covers no live cluster.
set -euo pipefail
export RUN_PYTHON="${RUN_PYTHON:-${RAGON_RUN_PYTHON:-python3}}"
export PYTHONDONTWRITEBYTECODE=1
source "${RUN_REPO:?}/runs/common.bash"
start_run 4987 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

if ! timeout 15 docker info --format "{{.ServerVersion}}" >"$RUN_EVIDENCE/docker-info.log" 2>&1; then
    rmdir -- "$fixture"
    trap - EXIT
    printf '%s\n' 'TOOLS-MISSING docker'
    exit 75
fi

cd "$RUN_REPO"
RAGON_SSHD_CONTAINER_TESTS=1 RAGON_REQUIRE_SSHD_CONTAINER=1 run_pytest 3 \
    tests/test_node_pairing.py::test_node_push_with_an_existing_key_on_a_real_sshd_leaves_only_the_locked_key_added \
    tests/test_node_pairing.py::test_node_push_with_a_one_time_password_is_interrupted_and_retried_on_a_real_sshd \
    tests/test_cluster_upgrade.py::test_a_node_that_stays_silent_is_asked_four_times_and_left_to_the_daily_run
finish_run
