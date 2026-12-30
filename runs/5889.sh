#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# Retrieve a model alias advertised by the model gate against a loopback engine.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5889 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
copy_source dreamference tests ragon-rs/tests/fixtures/node_key_lines.json || exit 1
prepare_run_python Pillow 'openai>=2.0' || exit 1
cd "$fixture/source"
export RAGON_REQUIRE_VENDOR_SDKS=1
run_pytest 1 tests/test_gate_vendor_sdks.py::test_openai_models_retrieve_returns_an_advertised_alias
finish_run
