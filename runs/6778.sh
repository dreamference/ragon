#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6778 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy, tzlocal'; then
    prepare_run_python tzlocal
fi
run_pytest 7 tests/test_hardware.py::test_snapshot_metadata_preserves_serializer_output \
    tests/test_hardware.py::test_metadata_is_not_written_through_a_link_to_the_serializer_output \
    tests/test_hardware.py::test_a_container_that_succeeds_gives_the_tensors_and_only_the_metadata
finish_run
