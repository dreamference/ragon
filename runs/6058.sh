#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=platform-specific kit=none tools=python3.11
# The installed Wi-Fi watchdog script against a stand-in nmcli.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6058 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 4 tests/test_network_retry_forever.py::test_a_direct_ethernet_link_does_not_skip_wifi_recovery \
    tests/test_network_retry_forever.py::test_a_wired_uplink_still_skips_wifi_recovery \
    tests/test_network_retry_forever.py::test_a_wired_uplink_beside_a_direct_link_still_skips_wifi_recovery
finish_run
