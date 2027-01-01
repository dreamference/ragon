#!/usr/bin/env bash
# Tracker #5397: a thread the agent's server refuses to open leaves its reason in the messenger bridge's log, and the
# bridges declare the capability that a thread with window tools needs. Stand-ins on loopback; no messenger account.
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5397 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs tests codex-patches/Cargo.lock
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
export RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER=
: > "$RUN_EVIDENCE/cargo.log"
run_test() {
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" "$@" 2>&1 | tee -a "$RUN_EVIDENCE/cargo.log"
}
run_test -p ragon-chat --test hub -- a_refus
run_test -p ragon-chat --test link -- a_chat_message_reaches_the_agent_through_ragon_web
run_test -p ragon-signal --lib -- a_refus
run_test -p ragon-signal --test daemon -- the_owners_question_is_answered_through_ragon_web
# By name, so a test that is gone, renamed or ignored cannot pass unnoticed.
for name in a_refused_thread_leaves_its_reason_in_the_bridges_log \
    a_refusals_own_words_never_reach_the_bridges_log \
    a_refused_resume_after_a_reconnection_leaves_its_reason_in_the_bridges_log \
    serve::tests::a_refusals_own_words_never_reach_the_log_or_the_status \
    a_chat_message_reaches_the_agent_through_ragon_web_an_approval_comes_back_and_a_restart_is_survived \
    serve::tests::a_refused_thread_leaves_its_reason_in_the_log \
    the_owners_question_is_answered_through_ragon_web_and_a_strangers_is_not; do
    grep -Fx "test $name ... ok" "$RUN_EVIDENCE/cargo.log" > /dev/null || { echo "not green: $name"; exit 1; }
done
finish_run
