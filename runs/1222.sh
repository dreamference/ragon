#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 1222 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
check_ci release-dry-run.yml 44a1501c055fb4c25d7c776b1f076d885cc494e0 \
    'build / desktop (arm64)|Python for the node with accounts|Desktop first account and sign-out' \
    --source \
    '.github/workflows/release-build.yml#desktop#Python for the node with accounts|python -m pip install --no-deps -e .' \
    '.github/workflows/release-build.yml#desktop#Desktop first account and sign-out|RAGON_REAL_GATE_PYTHON="$python_bin" RAGON_REAL_BIN="$ragon_bin" npx vitest run src/account-gate.real.test.ts' || exit 1
finish_run
