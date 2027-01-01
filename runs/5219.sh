#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5219 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_claude_conformance_node.py::test_the_command_finds_each_rows_rule_without_asking_every_rule \
    tests/test_claude_conformance_node.py::test_a_model_that_does_not_do_as_asked_fails
finish_run
