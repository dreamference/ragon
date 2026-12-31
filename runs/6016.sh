#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none tools=cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
export RUN_ISSUE=6016
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
source "$RUN_REPO/runs/common.bash"
start_run 6016 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$fixture"
cp -R "$RUN_REPO"/ragon-rs/{monitor,node-locator,safegit} .
cargo test --manifest-path monitor/Cargo.toml -j "${CARGO_BUILD_JOBS:-4}" \
    --lib -- --exact \
    checks::tests::a_weekly_limit_outlives_event_pruning_and_reports_its_reset \
    checks::tests::a_limit_lifted_early_stays_lifted_after_the_agent_leaves_the_table \
    checks::tests::agents_that_resume_from_a_limit_on_different_days_do_not_reopen_it |
    tee "$RUN_EVIDENCE/tests.log"
grep -q '3 passed; 0 failed' "$RUN_EVIDENCE/tests.log"
finish_run
