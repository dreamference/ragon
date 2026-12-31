#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=cargo
# Two roots with colliding names keep their own stores.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4849 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
source "$RUN_REPO/runs/index-proof.bash" || exit 1
prepare_index || exit 1
prove_index index::store::tests::colliding_root_names_keep_both_stores --lib || exit 1
finish_run
