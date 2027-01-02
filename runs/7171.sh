#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git
# Exercise status, query fallback and prompt readiness with damaged index fixtures.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-7171}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-7171-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 7171 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$RUN_REPO/runs/index-proof.bash"
prepare_index
prove_index damaged_index_manifest_is_reported_in_status_and_queries --test router
prove_index damaged_index_graph_does_not_hide_exact_results --test router
prove_index damaged_graph_coverage_does_not_hide_exact_results --test router
prove_index damaged_graph_only_does_not_advertise_ready_tools --test router
finish_run
