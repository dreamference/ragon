#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
# A snapshot captured without Git status detects a subsequent working-tree revert.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-7048}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-7048-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 7048 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$RUN_REPO/runs/index-proof.bash"
prepare_index
prove_index index::supervisor::tests::capture_with_failed_git_status_detects_a_later_revert --lib
finish_run
