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
run_pytest 8 \
    tests/test_forge_backup.py::test_a_set_with_a_damaged_forgejo_db_does_not_restore \
    tests/test_forge_backup.py::test_a_set_with_a_sound_forgejo_db_restores_it_and_leaves_the_set_alone \
    tests/test_forge_backup.py::test_a_set_is_on_the_disk_before_its_manifest_makes_it_whole \
    tests/test_forge_backup_target.py::test_a_published_set_is_flushed_before_retention
finish_run
