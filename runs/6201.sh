#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific kit=none tools=python3.11,pytest
# Reversible host setup exits 1 when a required Linux sysctl is skipped.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6201 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Linux ]] || exit 1
mkdir "$fixture/home"
export HOME="$fixture/home" PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 2 -o addopts= tests/test_host_setup_transaction.py::test_setup_reports_a_skipped_required_sysctl
finish_run
