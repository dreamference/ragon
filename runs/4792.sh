#!/usr/bin/env bash
# est_minutes=12 needs=none
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-4792}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
# A persistent compiler cache can outlive the isolated run fixture.
cargo_tmp=${TMPDIR:-/tmp}
source "$RUN_REPO/runs/common.bash"
start_run 4792 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" ]]
python3 -m pytest -q tests/test_remote_public_web_cli.py::test_log_reports_no_events_from_a_new_scratch_home tests/test_remote_public_web_cli.py::test_log_and_status_read_rotated_events_from_the_scratch_home | tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^2 passed in ' "$RUN_EVIDENCE/pytest.log"
copy_source ragon-rs desktop contracts specs scripts dreamference
rm "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source"
for name in the_public_log_records_signin_results_without_credentials the_public_log_notifies_the_monitor_on_a_new_lockout; do
    TMPDIR="$cargo_tmp" CARGO_INCREMENTAL=0 cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --test public_signin "$name" -- --exact | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
done
for name in public_log::tests::protected_transitions_use_the_reserved_segments public_log::tests::refusal_overflow_counts_per_address_and_minute_in_its_own_allowance public_log::tests::critical_records_rotate_and_restore_after_the_day_file_fills public_log::tests::routine_rows_share_a_budget_and_leave_room_for_security_events chat_repos::tests::full_access_typed_confirmation_grant_refusals_and_workspace_reset public_log::tests::rotated_history_preserves_counts_and_distinct_actions public_log::tests::only_a_private_regular_log_accepts_records; do
    TMPDIR="$cargo_tmp" CARGO_INCREMENTAL=0 cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --lib "$name" -- --exact | tee "$RUN_EVIDENCE/${name##*::}.log"
    expect_cargo_pass "$RUN_EVIDENCE/${name##*::}.log" "$name"
done
name=the_public_socket_logs_permission_choices_and_refusals
TMPDIR="$cargo_tmp" CARGO_INCREMENTAL=0 cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --test public_signin_ws "$name" -- --exact | tee "$RUN_EVIDENCE/socket-actions.log"
expect_cargo_pass "$RUN_EVIDENCE/socket-actions.log" "$name"
name=the_public_log_names_the_dispatched_admin_action
TMPDIR="$cargo_tmp" CARGO_INCREMENTAL=0 cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --test admin "$name" -- --exact | tee "$RUN_EVIDENCE/admin-action.log"
expect_cargo_pass "$RUN_EVIDENCE/admin-action.log" "$name"
cd desktop/ui
install_js
npm test -- src/admin/shell.test.ts -t 'shows public sign-in failures and lockouts' --reporter=json --outputFile="$RUN_EVIDENCE/admin.json"
expect_vitest_passes "$RUN_EVIDENCE/admin.json" 1 'shows public sign-in failures and lockouts'
finish_run
