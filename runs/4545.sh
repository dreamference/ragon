#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=4545
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 4545 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs contracts
rm "$fixture/source/ragon-rs/Cargo.toml"
test=relay::tests::a_closing_tab_does_not_interrupt_a_heartbeat_during_a_failed_handover
log="$RUN_EVIDENCE/heartbeat-4545.log"
cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --lib "$test" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$test"
finish_run
