#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=shared kit=none
# A hosted model's benchmark figures are refused in docs, site pages and release notes, in every language, unless the
# same block says who published them and every figure names its benchmark edition and its source.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5571 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 117 tests/test_hosted_figures.py
finish_run
