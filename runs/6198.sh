#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: the used refresh tokens of a session go when it ends or, left by an earlier release, at the next start; those of a live session stay and are still known as used.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6198 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 4 tests/test_refresh_rotation.py -k "test_an_ended_session_leaves_no_used_tokens or test_used_tokens_an_earlier_release_left"
finish_run
