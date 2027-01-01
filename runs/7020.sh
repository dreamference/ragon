#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=python3.11,git,tar
# covers: the run scripts named in the issue give cargo and vitest complete sources, also with the tar of a Mac.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7020 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python
cd "$RUN_REPO"
run_pytest 8 tests/test_run_source_setup.py
finish_run
