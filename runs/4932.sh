#!/usr/bin/env bash
# est_minutes=5
# Adapter library without the right to make symbolic links, and with overlapping starts. No model,
# engine or container is started. Needs the development Python environment; run it with Git Bash on
# Windows, where the ordinary account's own refusal of a link takes the place of the stand-in.
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=$(mktemp -d)
finish() {
    local status=$? result=FAIL
    if (( status == 0 )); then result=PASS; fi
    rm -rf -- "$work"
    echo "RUN-RESULT issue=4932 result=$result platform=$platform head=$head needs=none"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT

# By file, not by name: a renamed test cannot drop out of the proof unseen.
python -m pytest -q -rs --basetemp "$work/pytest" \
    tests/test_adapter_serving.py \
    tests/test_adapter_remove_withdraws.py \
    tests/test_adapter_refusal_branches.py \
    tests/test_file_lock.py | tee "$work/pytest.log"

# The cases of the package itself ran, and none of them was skipped on every kind of library.
python -m pytest -q -rA --basetemp "$work/named" tests/test_adapter_serving.py -k \
    "without_the_symlink_privilege_gets_its_adapters or cannot_be_listed or names_no_files \
    or after_a_full_disk or dies_while_it_copies or stays_whole_from_its_preparation \
    or cannot_open_the_lock or base_only_engine or in_another_living_process" \
    | tee "$work/named.log"
for name in \
    test_an_account_without_the_symlink_privilege_gets_its_adapters \
    test_a_folder_that_cannot_be_listed_is_still_published_whole \
    test_an_adapter_that_names_no_files_is_not_published_as_an_empty_folder \
    test_a_start_after_a_full_disk_serves_the_adapters_again \
    test_a_start_that_dies_while_it_copies_leaves_the_published_adapters_whole \
    test_an_engines_library_stays_whole_from_its_preparation_to_its_removal \
    test_a_start_that_cannot_open_the_lock_stops_advertising_the_adapters \
    test_the_gate_of_a_base_only_engine_reads_no_list_an_earlier_start_left \
    test_a_second_start_leaves_the_list_of_a_start_in_another_living_process; do
    grep -Eq "^PASSED .*::$name(\[|$)" "$work/named.log" || { echo "did not pass: $name"; exit 1; }
done
