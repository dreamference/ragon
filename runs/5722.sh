#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared tools=python3.11,pytest
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=5722
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-5722-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 5722 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
cd "$RUN_REPO"
"$RUN_PYTHON" -m pytest -q --runxfail \
    tests/test_model_gate_app_server.py::test_the_gate_relay_skips_start_when_the_installed_release_has_no_relay
finish_run
