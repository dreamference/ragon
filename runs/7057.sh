#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
# Java and .NET builds stage their tracked sibling build inputs, and those of a checked-out submodule.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-7057}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-7057-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 7057 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$RUN_REPO/runs/index-proof.bash"
prepare_index
prove_index index::plan::tests::nested_java_and_dotnet_plans_keep_in_repo_siblings --lib
prove_index index::plan::tests::java_and_dotnet_plans_keep_the_files_of_a_checked_out_submodule --lib
finish_run
