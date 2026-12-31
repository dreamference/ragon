#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=platform-specific kit=none tools=python3.11
# covers: the Mac installer with stand-ins for the system's tools; no account, service or network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5258 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 3 \
    tests/test_install_mac_node.py::test_a_node_without_its_service_is_not_called_advertised \
    tests/test_install_mac_node.py::test_the_node_id_is_written_once_where_the_daemon_reads_it
finish_run
