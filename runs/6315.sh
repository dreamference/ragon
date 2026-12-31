#!/bin/bash
# Run script for tracker #6315: a refused fleet import changes nothing.
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# The real function against stand-in machines and plugs: no model, no GPU, no network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6315 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 24 "tests/test_admin_x14_4.py::test_refused_fleet_import_leaves_settings_nodes_and_placement_unchanged" \
    "tests/test_admin_x14_4.py::test_a_fleet_import_that_fails_after_its_checks_is_put_back" \
    "tests/test_admin_x14_4.py::test_putting_a_saved_file_back_on_a_full_disk_does_not_cut_it_short" \
    "tests/test_admin_x14_4.py::test_one_put_back_that_fails_does_not_stop_the_others" \
    "tests/test_admin_x14_4.py::test_a_refused_import_keeps_a_node_paired_meanwhile" \
    "tests/test_admin_x14_4.py::test_a_failed_accounts_copy_leaves_no_empty_database" \
    "tests/test_admin_x14_4.py::test_a_second_import_cannot_start_while_one_applies" \
    "tests/test_admin_x14_4.py::test_a_refused_import_keeps_a_setting_another_writer_saved_meanwhile" \
    "tests/test_admin_x14_4.py::test_a_setting_saved_during_a_refused_import_stays_and_the_imported_one_goes" \
    "tests/test_admin_x14_4.py::test_a_drain_set_during_a_refused_import_stays_and_the_imported_rules_go" \
    "tests/test_admin_x14_4.py::test_the_launcher_holds_the_same_lock_for_the_settings_file" \
    "tests/test_admin_x14_4.py::test_an_accounts_database_opened_during_the_import_is_never_removed" \
    "tests/test_admin_x14_4.py::test_one_file_that_cannot_be_put_back_does_not_stop_the_rest_of_its_section" \
    "tests/test_admin_x14_4.py::test_a_failed_accounts_copy_keeps_a_database_another_writer_made"
finish_run
