#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=cargo
# An exact request that was acknowledged survives the drain.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4846 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
source "$RUN_REPO/runs/index-proof.bash" || exit 1
prepare_index || exit 1
prove_index requests::tests::acknowledged_exact_survives_drain --lib || exit 1
finish_run
