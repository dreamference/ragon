#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5208 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy, tzlocal'; then
    prepare_run_python tzlocal
fi
run_pytest 4 \
    tests/test_install_mac_node.py::test_mac_install_fixture_allows_slow_startup \
    'tests/test_install_mac_node.py::test_mac_node_install_asks_for_no_pairing[explicit-off]' \
    tests/test_install_mac_node.py::test_the_engine_is_unpacked_root_owned_and_the_daemon_installed
finish_run
