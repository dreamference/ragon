#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6761 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 28 \
    tests/test_forge_backup.py::test_a_set_with_a_damaged_forgejo_db_does_not_restore \
    tests/test_forge_backup.py::test_a_set_with_a_sound_forgejo_db_restores_it_and_leaves_the_set_alone \
    tests/test_forge_backup.py::test_a_set_is_on_the_disk_before_its_manifest_makes_it_whole \
    tests/test_forge_backup_target.py::test_a_published_set_is_flushed_before_retention \
    tests/test_forge_backup_target.py::test_a_receiver_never_prunes_for_a_set_another_one_has_not_flushed \
    tests/test_forge_backup_target.py::test_a_set_whose_flush_failed_is_no_reason_to_prune \
    tests/test_forge_backup_target.py::test_a_retry_that_breaks_off_keeps_the_copy_held \
    tests/test_forge_backup_target.py::test_a_received_set_that_cannot_restore_takes_no_good_one_away \
    tests/test_forge_backup_target.py::test_a_staged_set_must_restore_before_publication \
    tests/test_forge_backup_target.py::test_a_folder_given_to_another_node_during_a_copy_is_left_alone \
    tests/test_forge_backup_target.py::test_a_writer_never_prunes_for_a_set_the_folders_next_node_has_not_flushed
finish_run
