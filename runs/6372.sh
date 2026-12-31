#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6372 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy, tzlocal'; then
    prepare_run_python
fi
run_pytest 41 tests/test_server_start_ready.py::test_stop_during_default_load_suppresses_fallback \
    tests/test_server_start_ready.py::test_stop_before_the_launch_starts_no_engine \
    tests/test_vllm_server_start_env.py \
    tests/test_engine_fallback.py::test_an_out_of_memory_kill_cancels_the_fallback_also_after_our_stop \
    tests/test_engine_fallback.py::test_fallback_rechecks_the_failed_launch_before_replacing_it \
    tests/test_engine_fallback.py::test_fatal_default_engine_is_stopped_before_fallback_preflight \
    tests/test_engine_fallback.py::test_overtaken_fallback_does_not_publish_loading \
    tests/test_engine_fallback.py::test_memory_guard_exit_cancels_fallback_before_staging \
    tests/test_engine_fallback.py::test_docker_stop_refusal_keeps_current_launch_generation
finish_run
