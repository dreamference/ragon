#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5073 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux

copy_source contracts docs dreamference ragon-rs release scripts tests install.sh setup.py README.md
cd "$fixture/source"
prepare_run_python
suite=tests/test_install_mac_node.py
run_pytest 16 \
    "$suite::test_supported_mac_installs_unattended_in_older_mode" \
    "$suite::test_supported_mac_dry_run_shows_chip_without_a_consent_step" \
    "$suite::test_the_mac_guide_lists_supported_chips_without_a_figure" \
    tests/test_fit_sh.py::test_supported_mac_has_the_m5_memory_tier_without_a_notice_or_figures \
    tests/test_fit_sh.py::test_m2_needs_both_48_gb_and_macos_27_2
finish_run
