#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# Oversized manifests above STATE_READ_CAP are refused before replacing the store.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-6756}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-6756-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 6756 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$RUN_REPO/runs/index-proof.bash"
prepare_index
prove_index manifest::tests::manifest_save_refuses_payload_above_state_read_cap --lib
prove_index index::store::tests::an_install_whose_manifest_is_too_large_keeps_the_previous_store --lib
finish_run
