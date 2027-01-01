#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3,jq
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5209 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy, tzlocal'; then
    prepare_run_python tzlocal
fi
run_pytest 2 \
    tests/test_scoop_manifest.py::test_base64_probe_can_report_bsd_refusal_after_slow_startup \
    tests/test_scoop_manifest.py::ScoopManifestTests::test_caller_path_reaches_step_and_bsd_base64_skips_publish
finish_run
