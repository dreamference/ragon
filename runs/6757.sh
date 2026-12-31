#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
# A failed git status falls back to stat comparison instead of reporting a clean tree.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-6757}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-6757-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 6757 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$RUN_REPO/runs/index-proof.bash"
prepare_index
prove_index changed::tests::failed_git_status_falls_back_to_stat_and_detects_working_tree_edit --lib
finish_run
