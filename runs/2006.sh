#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
# covers: starting adapters keeps user backups, shortcuts and entries of the hub library, and replaces only its own old links.
# Not shown: the same on Windows, where links need Developer Mode.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 2006 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
tests=(
    prepare_for_ragon_serve_keeps_user_backups_and_unlisted_shortcuts
    prepare_for_ragon_serve_refuses_to_replace_user_entry_at_adapter_name
    prepare_for_ragon_serve_refuses_corrupt_link_record
    prepare_for_ragon_serve_keeps_a_user_shortcut_to_a_missing_snapshot
    the_first_start_after_an_update_keeps_serving_an_existing_alias
    the_first_start_after_an_update_replaces_the_alias_of_an_older_adapter
    switching_hubs_keeps_a_live_shortcut_listed_by_the_previous_hub
    an_unscoped_gate_list_cannot_replace_an_occupied_alias
    prepare_for_ragon_serve_links_the_adapters_into_the_library
)
run_pytest 12 "${tests[@]/#/tests/test_adapter_serving.py::test_}"
finish_run
