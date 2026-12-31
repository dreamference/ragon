#!/usr/bin/env bash
# Tracker #6707: a Signal migration that is rolled back gives the bridge its conversation back,
# and the next hand-over to the account's home keeps the threads of both copies.
# The migration runs on scripted commands and real files; no messenger account, sudo, model or GPU.
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6707 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs tests codex-patches/Cargo.lock
cd "$fixture/source/ragon-rs"
# As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
for manifest in */Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest" && cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = [%s]\n' '"signal"' > Cargo.toml
cp ../codex-patches/Cargo.lock Cargo.lock
target=${CARGO_TARGET_DIR:-$fixture/target}
cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p ragon-signal --lib -- migrate:: 2>&1 | tee "$RUN_EVIDENCE/cargo-0.log"
cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p ragon-signal --test daemon -- conversation 2>&1 | tee "$RUN_EVIDENCE/cargo-1.log"
# By name, so a test that is gone, renamed or ignored cannot pass unnoticed.
for name in a_hand_over_loses_no_thread_of_the_account_s_or_of_the_folder_s_conversation migrate::tests::a_rolled_back_bridge_has_the_conversation_it_handed_over migrate::tests::a_rolled_back_bridge_keeps_a_conversation_that_went_on_in_its_folder; do
    cat "$RUN_EVIDENCE"/cargo-*.log | grep -Fx "test $name ... ok" > /dev/null || { echo "not green: $name"; exit 1; }
done
finish_run
