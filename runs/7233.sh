#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared tools=git,python3.11
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}" RUN_ISSUE=7233
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7233 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RAGON_BIN:-} ]]; then
    RAGON_BIN=$(linux_launcher)
fi
export RAGON_BIN RAGON_RELEASE_GATE=1
if [[ -z ${RUN_PYTHON:-} ]] || ! "$RUN_PYTHON" -c 'import pytest'; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_code_index_session_built.py::test_packaged_exec_reports_a_failing_helper_and_keeps_running \
    tests/test_code_index_session_built.py::test_packaged_session_that_dies_later_prints_nothing
finish_run
