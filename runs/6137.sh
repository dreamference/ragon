#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# While a hand-off waits, the user's own page loads go through the browser's existing checks,
# and the dialogs of their pages are left to them.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6137 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
umask 022
if [[ -z ${RUN_CODEX_WORKSPACE:-} ]]; then
    export_codex || exit 1
    RUN_CODEX_WORKSPACE=$fixture/src/codex-rs
fi
for source in act_tools devtools elicit mcp mutations read_tools triggers; do
    cmp "$RUN_REPO/ragon-rs/browser/src/$source.rs" "$RUN_CODEX_WORKSPACE/ragon/browser/src/$source.rs"
done
cd "$RUN_CODEX_WORKSPACE"
tests=(
    act_tools::tests::a_link_the_user_follows_during_a_handoff_loads_before_done
    act_tools::tests::a_form_the_user_sends_during_a_handoff_is_asked_about_and_sent_before_done
    act_tools::tests::a_form_approved_after_done_is_still_sent
    act_tools::tests::a_form_the_user_refuses_during_a_handoff_is_not_sent
    act_tools::tests::a_handoff_is_refused_while_another_action_runs
    act_tools::tests::browser_calls_wait_for_user_control_to_end
    act_tools::tests::a_dialog_during_a_handoff_is_the_users_until_it_ends
    act_tools::tests::a_dialog_the_user_answered_during_a_handoff_is_not_dismissed_after_it
    devtools::tests::a_dialog_is_the_users_while_they_have_the_tabs
    read_tools::tests::a_page_the_user_loads_during_a_handoff_asks_for_its_embedded_frames_once
)
cargo test --release -p ragon-browser --lib -- "${tests[@]}" --exact 2>&1 | tee "$RUN_EVIDENCE/browser.log"
for test_name in "${tests[@]}"; do
    grep -Fqx "test $test_name ... ok" "$RUN_EVIDENCE/browser.log"
done
finish_run
