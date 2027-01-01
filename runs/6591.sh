#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux scope=shared kit=none tools=cargo,git,python3
# covers: applying a nested file under diff.noprefix with Windows-style Git line endings.
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6591
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6591 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

workspace=${RAGON_RUN_CODEX_WORKSPACE:-}
if [[ -z "$workspace" ]]; then
    export_codex
    workspace=$fixture/src/codex-rs
fi
name=worktree::tests::apply_ignores_diff_noprefix
log=$RUN_EVIDENCE/worktree-autocrlf.log
(cd "$workspace" &&
    cargo test -p ragon-launcher --lib -j "${RAGON_RUN_JOBS:-4}" "$name" -- --exact --include-ignored) > "$log" 2>&1
expect_cargo_pass "$log" "$name"
finish_run
