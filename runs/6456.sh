#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=platform-specific kit=none tools=cargo,strace
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6456 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/node-package
manifest=$fixture/source/ragon-rs/node-package/Cargo.toml
export CARGO_TARGET_DIR="$fixture/target"
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$manifest" --lib \
    models::tests::a_leftover_staging_journal_does_not_block_rollback -- --exact | tee "$fixture/test.log"
grep -q '1 passed; 0 failed' "$fixture/test.log"

# The order on the real apply: staged journal synced, renamed into place, directory synced, only
# then the first model move.
strace -f -qq -yy -e trace=fsync,rename,renameat,renameat2 -o "$fixture/syscalls.log" \
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$manifest" --lib \
    models::tests::apply_records_replaced_and_added_models_in_the_on_disk_journal -- --exact >/dev/null
awk '
    /fsync.*journal\.json\.tmp>.*= 0$/ { staged_sync = NR }
    /rename.*journal\.json\.tmp".*journal\.json".*= 0$/ { publish = NR }
    /fsync.*\/\.rollback>.*= 0$/ { rollback_sync = NR }
    /rename.*whisper\/small\.bin/ && !first_move { first_move = NR }
    END { exit !(staged_sync && staged_sync < publish && publish < rollback_sync && rollback_sync < first_move) }
' "$fixture/syscalls.log"
finish_run
