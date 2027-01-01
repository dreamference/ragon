#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6760 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 27 \
    tests/test_forge_restore.py::test_interrupted_swap_finishes_move \
    tests/test_forge_restore.py::test_interrupted_restore_finishes_role_and_config \
    tests/test_forge_restore.py::test_interrupted_swap_restores_former_directory \
    tests/test_forge_restore.py::test_a_swap_that_cannot_be_settled_keeps_the_forge_stopped \
    tests/test_forge_restore.py::test_a_second_restore_first_settles_the_one_that_was_broken_off \
    tests/test_forge_restore.py::test_a_restore_that_was_put_back_is_not_finished_later \
    tests/test_forge_restore.py::test_interrupted_rollback_puts_former_data_back_before_start \
    tests/test_forge_restore.py::test_a_rollback_works_on_a_full_disk \
    tests/test_forge_restore.py::test_a_rollback_that_cannot_write_and_is_cut_off_is_finished \
    tests/test_forge_restore.py::test_a_rollback_cut_off_among_the_settings_is_finished \
    tests/test_forge_restore.py::test_a_setting_that_cannot_be_put_back_keeps_the_forge_stopped
finish_run
