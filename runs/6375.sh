#!/usr/bin/env bash
# Tracker #6375: a chat is told once when a part of a final answer was not delivered, and a report is called a report.
# Stand-ins on loopback; no messenger account, model or GPU.
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6375 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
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
for one in ragon-chat:discord:a_refused_part ragon-chat:matrix:a_refused_part ragon-chat:matrix:matrix_answer ragon-chat:telegram:a_refused_part ragon-signal:lib:refused_part; do
    IFS=: read -r package kind name <<< "$one"
    if [[ "$kind" == lib ]]; then which=(--lib); else which=(--test "$kind"); fi
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" -p "$package" "${which[@]}" -- "$name" 2>&1 | tee "$RUN_EVIDENCE/cargo-$n.log"
    n=$((n + 1))
done
# By name, so a test that is gone, renamed or ignored cannot pass unnoticed.
for name in matrix_answer_with_two_refused_parts_is_warned_about_once matrix_answer_worded_like_a_report_is_still_warned_about serve::tests::a_refused_part_of_a_report_is_said_as_a_report serve::tests::a_refused_part_of_a_final_answer_is_reported_to_the_chat; do
    cat "$RUN_EVIDENCE"/cargo-*.log | grep -Fx "test $name ... ok" > /dev/null || { echo "not green: $name"; exit 1; }
done
[[ $(cat "$RUN_EVIDENCE"/cargo-*.log | grep -cFx "test a_refused_part_of_a_final_answer_is_reported_to_the_chat ... ok") == 3 ]] || { echo "not green on all three chat adapters"; exit 1; }
finish_run
