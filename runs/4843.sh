#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=cargo
# Indexing refuses the home folder, the root and links to them.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4843 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
source "$RUN_REPO/runs/index-proof.bash" || exit 1
prepare_index || exit 1
prove_index indexing_refuses_home_root_and_their_links --test index || exit 1
finish_run
