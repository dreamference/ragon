#!/usr/bin/env bash
# est_minutes=14 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,npm,cargo
# covers: setting one limit of a person keeps the other; null clears one; the person form sends only what was changed,
# also after a save whose re-read failed, keeps what is not saved yet, and forgets a limit put back to its saved value,
# but not while a save of it is running or its answer was lost.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6916 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
tests=(
    tests/test_admin_accounts.py::test_user_session_limit_edit_keeps_the_daily_limit
    tests/test_admin_accounts.py::test_user_limit_edit_clears_only_the_limit_sent_as_null
)
run_pytest 2 "${tests[@]}" || exit 1
copy_source desktop/ui desktop/shared ragon-rs contracts dreamference
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npm test -- src/admin/pages/accounts/AccountsPage.test.tsx -t 'bug #6916' --reporter=json \
    --outputFile="$RUN_EVIDENCE/form.json" 2>&1 | tee "$RUN_EVIDENCE/form.log"
expect_vitest_passes "$RUN_EVIDENCE/form.json" 15 'bug #6916' || exit 1
# What the page reads when the node's runner wrote and gave no answer, from the web server as built.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
name=a_change_whose_runner_gives_no_answer_is_answered_as_unconfirmed
cd "$fixture/source/ragon-rs/web"
cargo test --test admin_jobs "$name" -- --exact > "$RUN_EVIDENCE/unconfirmed.log" 2>&1 || exit 1
expect_cargo_pass "$RUN_EVIDENCE/unconfirmed.log" "$name" || exit 1
finish_run
