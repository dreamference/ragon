#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5073 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux

copy_source contracts docs dreamference ragon-rs release scripts tests website install.sh setup.py README.md
cd "$fixture/source"
prepare_run_python
suite=tests/test_install_mac_node.py
texts=tests/test_site_no_history.py
run_pytest 35 \
    "$suite::test_an_untested_chip_is_installed_after_one_yes" \
    "$suite::test_an_untested_chip_without_a_yes_installs_nothing" \
    "$suite::test_an_untested_chip_needs_the_flag_where_nobody_can_confirm" \
    "$suite::test_a_tested_chip_is_installed_with_no_notice_and_no_question" \
    "$suite::test_every_place_marks_the_same_chips_as_untested" \
    "$suite::test_the_mac_guide_lists_m3_and_m4_as_untested_without_a_figure" \
    tests/test_fit_sh.py::test_an_untested_chip_is_named_and_gets_no_figure \
    "$texts::test_the_site_calls_m3_and_m4_untested_and_never_supported" \
    "$texts::test_the_guides_and_the_readme_never_admit_an_m3_without_calling_it_untested"
finish_run
