#!/usr/bin/env bash
# est_minutes=11 needs=none platform=linux scope=shared kit=none tools=git,cargo,bwrap,systemd-run,sleep
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}" RUN_ISSUE=7163
source "$RUN_REPO/runs/common.bash"
start_run 7163 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
log="$RUN_EVIDENCE/index-lifecycle.log"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
export RAGON_REQUIRE_INDEXERS=1
cargo test --locked -j "${CARGO_BUILD_JOBS:-4}" \
    --manifest-path "$RUN_REPO/ragon-code-rs/Cargo.toml" --test index \
    index_lifecycle_ -- --show-output > "$log" 2>&1 ||
    {
        tail -n 35 "$log"
        ! grep -q 'is not installed, and RAGON_REQUIRE_INDEXERS is set' "$log" ||
            block_run 'the pinned indexers (ragon-admin code setup), Rust 1.95.0 with rust-analyzer, bwrap and a systemd user manager are needed'
        exit 1
    }
grep -Eq '^test result: ok\. 8 passed; 0 failed; 0 ignored;' "$log"
for name in \
    index_wait_repairs_damaged_graph_store_and_manifest \
    reopens_after_the_fixture_supervisor_is_killed \
    same_commit_rebuilds_an_old_exact_store_layout \
    session_publishes_the_first_graph_after_quiet_hours \
    start_failure_does_not_leave_a_building_marker \
    stopped_model_refreshes_a_live_sessions_exact_store \
    stopped_model_refreshes_while_queries_keep_coming \
    telemetry_reports_supervisor_failure_before_execution
do
    grep -Fxq "test index_lifecycle_$name ... ok" "$log"
done
finish_run
