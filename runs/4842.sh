#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=cargo
# A switched-off index is not advertised to the model.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4842 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
source "$RUN_REPO/runs/index-proof.bash" || exit 1
prepare_index || exit 1
prove_index disabled_index_has_no_prompt_block_or_tool_advertisement --test router || exit 1
finish_run
