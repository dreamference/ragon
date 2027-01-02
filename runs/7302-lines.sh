#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=cargo
# Prove the shared bridge sign-in sentences and hourly notification record.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-7302}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || cat "$RUN_REPO/.ragon-commit" 2>/dev/null || true)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7302 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/bridge-wait codex-patches/Cargo.lock

cd "$fixture/source/ragon-rs/bridge-wait"
cp ../../codex-patches/Cargo.lock Cargo.lock
log="$RUN_EVIDENCE/7302-lines.log"
printf 'head=%s\n' "$RUN_HEAD" | tee "$log"
status=0
cargo test --jobs "${CARGO_BUILD_JOBS:-4}" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" 2>&1 |
    tee -a "$log" || status=$?
if [[ $status == 0 ]]; then
    for name in workers_and_restart_share_one_hour_across_reasons \
        recovery_survives_restart_until_delivery \
        acknowledged_recovery_keeps_cooldown_without_another_back_line; do
        if ! grep -Fxq "test $name ... ok" "$log"; then
            printf 'Missing passing test %s\n' "$name" | tee -a "$log"
            status=1
        fi
    done
fi
printf 'exit=%s\n' "$status" | tee -a "$log"
[[ $status == 0 ]]
finish_run
