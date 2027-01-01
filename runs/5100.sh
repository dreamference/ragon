#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,docker,ssh,ssh-keygen,openssl
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5100 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
export RAGON_SSHD_CONTAINER_TESTS=1 RAGON_REQUIRE_SSHD_CONTAINER=1
run_pytest 1 tests/test_node_pairing.py::test_node_remove_command_against_real_sshd_container_keeps_other_keys_and_pins
finish_run
