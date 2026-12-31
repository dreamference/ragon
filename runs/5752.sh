#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=shared kit=none tools=cargo,git
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
export RUN_ISSUE=5752
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
source "$RUN_REPO/runs/common.bash"
start_run 5752 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

export AGREED_INTERFACE=ragon-rs-automations@1 AGREED_INTERFACE_IMPL=real
bash "$RUN_REPO/ragon-rs/automations-runner/test.sh" -j "${CARGO_BUILD_JOBS:-4}" \
    --test runner -- quiet_worktree_run_releases_clean_checkout_and_branch \
    kept_worktrees_are_capped_at_fifteen_without_losing_work --exact |
    tee "$RUN_EVIDENCE/quiet.log"
grep -q '2 passed; 0 failed' "$RUN_EVIDENCE/quiet.log"

cp -R "$RUN_REPO/ragon-rs/automations" "$fixture/automations"
cargo test --manifest-path "$fixture/automations/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" \
    --test automations -- old_run_record_outlives_its_worktree --exact |
    tee "$RUN_EVIDENCE/retention.log"
grep -q '1 passed; 0 failed' "$RUN_EVIDENCE/retention.log"
finish_run
