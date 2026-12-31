#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail

export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-6175}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-${TMPDIR:-/tmp}}
source "$RUN_REPO/runs/common.bash"
start_run 6175 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/desk ragon-rs/airgapped ragon-rs/safegit
cd "$fixture/source/ragon-rs/desk"
for name in an_undo_cut_off_during_restore_is_finished_by_the_next_one \
    a_new_snapshot_drops_the_mark_of_a_cut_off_undo \
    a_snapshot_over_the_cap_keeps_the_target_of_a_cut_off_undo; do
    cargo test --lib -j "${RAGON_RUN_JOBS:-4}" --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
        "undo::tests::$name" -- --exact | tee "$fixture/test.log"
    grep -q '1 passed; 0 failed; 0 ignored' "$fixture/test.log"
done
finish_run
