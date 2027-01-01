#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 2168 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy, tzlocal'; then
    prepare_run_python tzlocal
fi
run_pytest 3 tests/test_model_gate_claude_images.py::test_the_recorded_engine_treats_a_text_prompt_as_text \
    tests/test_model_gate_claude_images.py::test_the_openai_routes_pass_on_the_engines_refusal_of_a_gif
finish_run
