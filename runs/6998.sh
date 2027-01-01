#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6998 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop/ui desktop/shared ragon-rs contracts dreamference || exit 1
cd "$fixture/source/desktop/ui" || exit 1
install_js > "$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
npm test -- src/admin/pages/accounts/AccountsPage.test.tsx -t 'bug #6998' --maxWorkers=2 --reporter=json \
    --outputFile="$RUN_EVIDENCE/form.json" > "$RUN_EVIDENCE/form.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/form.json" 25 'bug #6998' || exit 1
if [[ ${RUN_PYTHON_READY:-} == 1 ]]; then
    select_run_python
else
    prepare_run_python tzlocal
fi
cd "$RUN_REPO"
run_pytest 1 tests/test_admin_accounts.py::test_group_membership_edit_refuses_a_stale_snapshot
# What the page reads when the node's runner wrote and gave no answer, from the web server as built.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
name=a_change_whose_runner_gives_no_answer_is_answered_as_unconfirmed
cd "$fixture/source/ragon-rs/web"
cargo test --test admin_jobs "$name" -- --exact > "$RUN_EVIDENCE/unconfirmed.log" 2>&1 || exit 1
expect_cargo_pass "$RUN_EVIDENCE/unconfirmed.log" "$name" || exit 1
finish_run
