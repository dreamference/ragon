#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
export RUN_ISSUE=7120
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
source "$RUN_REPO/runs/common.bash"
start_run 7120 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$RUN_REPO/runs/worktree-proof.bash"
prepare_worktree_proof
name=worktree::tests::discard_keeps_noncanonical_usage_markers
cargo test --manifest-path Cargo.toml -j "${CARGO_BUILD_JOBS:-4}" --lib "$name" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/worktree.log"
expect_cargo_pass "$RUN_EVIDENCE/worktree.log" "$name"
finish_run
