#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,openssl
# covers: on a terminal of 40 by 12 the sign-in form keeps the focused field and its error in view after a long paste, a name takes no pasted lines, and Ctrl+U clears the field.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5907 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    short_terminal_keeps_focused_field_and_error_visible_after_paste
    short_terminal_keeps_the_first_accounts_form_visible_after_paste
    a_name_takes_no_pasted_lines_and_ctrl_u_clears_the_focused_field
)
cargo test --release -p ragon-launcher --test auth_screen -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
