#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=python3.11
# The runner's Mac pieces with the Mac's values. The suite itself on a Mac is its own named run.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5589 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
tests=tests/test_codex_test_runner.py
run_pytest 7 \
    "$tests::test_a_run_started_by_a_sandboxed_agent_hides_the_sandbox_from_the_tests" \
    "$tests::test_a_run_inside_seatbelt_is_refused_before_the_build" \
    "$tests::test_a_mac_links_with_apples_own_linker" \
    "$tests::test_a_macs_own_temporary_folder_gives_way_to_tmp" \
    "$tests::test_a_mac_gets_the_published_universal_nextest"
finish_run
