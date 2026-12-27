#!/usr/bin/env bash
# est_minutes=22 needs=none platform=mac scope=platform-specific
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 1350 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts/ragon-rs-automations/v1
# These leaf crates build outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target"
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export AGREED_INTERFACE=ragon-rs-automations@1 AGREED_INTERFACE_IMPL=real
cd "$fixture/source/ragon-rs"
cargo test --release -j 2 --manifest-path automations-sched/Cargo.toml --test scheduler \
    off_across_one_due_time_gives_one_catch_up -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/due.log"
grep -Fxq 'test off_across_one_due_time_gives_one_catch_up ... ok' "$RUN_EVIDENCE/due.log"

require_mac_session
: "${RUN_KIT:?}"
RUN_KIT=$(cd "$RUN_KIT" && pwd -P)
ragon="$RUN_KIT/bin/ragon"
if [[ ! -x $ragon ]]; then
    ragon="$RUN_KIT/ragon"
fi
test -x "$ragon"

cargo test --release -j 2 --manifest-path automations-sched/Cargo.toml --test scheduler \
    macos_launchd_registration_records_one_run -- --exact --nocapture 2>&1 |
    tee "$RUN_EVIDENCE/launchd.log"
grep -Fxq 'test macos_launchd_registration_records_one_run ... ok' "$RUN_EVIDENCE/launchd.log"
if grep -Fq 'GUI login session on this headless Mac' "$RUN_EVIDENCE/launchd.log"; then
    exit 1
fi

RAGON_BIN="$ragon" cargo test --release -j 2 --manifest-path automations-runner/Cargo.toml \
    --test scheduled_app_server scheduled_cron_edits_its_worktree_through_the_real_app_server \
    -- --ignored --exact --nocapture 2>&1 | tee "$RUN_EVIDENCE/app-server.log"
grep -Fxq 'test scheduled_cron_edits_its_worktree_through_the_real_app_server ... ok' "$RUN_EVIDENCE/app-server.log"
finish_run
