#!/usr/bin/env bash
# Tracker #6361: a restart note goes only to a paired chat, and is said once the air gap is off.
# Stand-ins on loopback; no messenger account, model or GPU.
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6361 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs tests/fixtures codex-patches/Cargo.lock
cd "$fixture/source/ragon-rs"
# Fresh file times, so a shared build folder cannot keep an older build.
find . -type f -exec touch {} +
# As the release export does: one workspace, the crates' own empty tables dropped, its lockfile.
for manifest in */Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$fixture/manifest" && cat "$fixture/manifest" > "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = ["chat", "signal"]\n' > Cargo.toml
cp ../codex-patches/Cargo.lock Cargo.lock
target=${CARGO_TARGET_DIR:-$fixture/target}
n=0
for one in ragon-chat:hub:restart; do
    IFS=: read -r package kind name <<< "$one"
    if [[ "$kind" == lib ]]; then which=(--lib); else which=(--test "$kind"); fi
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p "$package" "${which[@]}" -- "$name" 2>&1 | tee "$RUN_EVIDENCE/cargo-$n.log"
    n=$((n + 1))
done
# By name, so a test that is gone, renamed or ignored cannot pass unnoticed.
for name in restart_recovers_or_reports_accepted_followups a_restart_says_nothing_to_a_chat_that_is_not_paired a_restart_note_held_back_by_the_air_gap_is_said_when_it_is_off; do
    cat "$RUN_EVIDENCE"/cargo-*.log | grep -Fx "test $name ... ok" > /dev/null || { echo "not green: $name"; exit 1; }
done
finish_run
