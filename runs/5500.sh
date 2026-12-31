#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# covers: without Avahi the sign-in hint names a DNS name of the gate's certificate and the configured model port.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5500 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 2 \
    tests/test_node.py::test_enable_without_avahi_prints_a_certificate_covered_login_origin \
    tests/test_node.py::test_enable_without_avahi_installs_it_or_publishes_nothing
finish_run
