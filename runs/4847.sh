#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=cargo
# show pages to the real end of a definition.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4847 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
source "$RUN_REPO/runs/index-proof.bash" || exit 1
prepare_index || exit 1
prove_index show_pages_to_the_actual_definition_end --test router || exit 1
finish_run
