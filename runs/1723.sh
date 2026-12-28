#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark scope=shared tools=python3.11
# covers: The built ragon ends, or goes on with, each turn whose model node refuses, cuts or falls silent.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 1723 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
RAGON_BIN=$(linux_launcher) || exit 1
# With the gate on, a build without the limit fails here instead of being skipped.
export RAGON_BIN RAGON_RELEASE_GATE=1
prepare_run_python pexpect pyte pytest-xdist || exit 1
cd "$RUN_REPO"
run_pytest 16 -n 8 tests/test_node_silence.py || exit 1
finish_run
