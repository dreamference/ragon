#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=pytest,python3.11
set -eu
repo=${RUN_REPO:-$(dirname "$0")/..}
cd "$repo"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
result=FAIL
if fixture=$(mktemp -d); then
    trap 'rm -rf -- "$fixture"' EXIT
    if "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --runxfail --basetemp="$fixture/pytest" \
        tests/test_codex_test_runner.py::test_the_overlay_replaces_an_existing_windows_long_path_snapshot \
        tests/test_codex_test_runner.py::test_the_overlay_copies_a_snapshot_whose_source_path_is_long_on_windows \
        tests/test_codex_test_runner.py::test_an_overlay_folder_that_is_long_on_windows_is_not_taken_for_empty \
        tests/test_codex_test_runner.py::test_snapshots_with_long_windows_paths_are_hashed_and_accepted \
        tests/test_codex_test_runner.py::test_an_overlay_on_a_network_share_is_found_under_its_extended_name \
        tests/test_codex_branded_builder.py::test_the_snapshot_scan_reads_long_windows_paths; then
        result=PASS
    fi
fi
printf 'RUN-RESULT issue=4434 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
