#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5073 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux

copy_source contracts dreamference release scripts tests website
cd "$fixture/source"
prepare_run_python
run_pytest 21 \
    tests/test_site_no_history.py::test_the_site_admits_m2_and_later_without_an_untested_label \
    tests/test_site_fit.py::test_mac_fit_families_name_supported_chips_and_keep_m1_as_a_client
finish_run
