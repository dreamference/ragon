#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux tools=python3.11,docker
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5280 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux

copy_source dreamference tests setup.py README.md
cd "$fixture/source"
prepare_run_python
export RAGON_FORGE_CONTAINER_TESTS=1
run_pytest 4 \
    tests/test_forge_service.py::test_starting_a_second_accounts_forge_preserves_the_first \
    tests/test_forge_service.py::test_stop_upgrades_an_installed_name_only_forge_unit \
    tests/test_node_role_provisioner.py::test_forge_provision_probe_checks_the_account_data_mount \
    tests/test_forge_private.py::test_the_running_forge_survives_a_second_accounts_service
finish_run
