#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none
# Tests give the same result on every machine (issues 4470, 4475, 4659, 4566).
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4470 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
python=${PYTHON:-$RUN_REPO/.venv/bin/python}
command -v "$python" >/dev/null && command -v cargo >/dev/null || exit 1

# 4470: the files that asked the machine's docker, and the guard; 4475 and 4659: their tests.
"$python" -W error::DeprecationWarning -m pytest -q -p no:cacheprovider \
    "tests/test_accounts_enterprise_recheck.py::test_the_suspension_time_query_binds_by_name"
"$python" -m pytest -q -p no:cacheprovider \
    tests/test_conftest_guards.py tests/test_cluster_certificates.py \
    tests/test_advisor_link_server.py tests/test_front_door_advisor.py \
    tests/test_cluster_upgrade.py tests/test_node_leave.py tests/test_cluster_door.py \
    tests/test_accounts_migrate.py \
    "tests/test_advisor_command.py::test_the_simulated_windows_setup_asks_no_program_of_a_mac_host" \
    "tests/test_advisor_command.py::test_a_failed_windows_start_leaves_the_stage_of_another_setup_alone" \
    "tests/test_advisor_command.py::test_a_windows_stage_that_does_not_stop_is_told_beside_the_reason"

# 4566: a debug build, which checks overflow.
name=the_feedback_cursor_reaches_every_upload_and_each_page_reads_a_bounded_part
cargo test --manifest-path ragon-rs/web/Cargo.toml --test admin "$name" -- --exact \
    2>&1 | tee "$fixture/cargo.log"
expect_cargo_pass "$fixture/cargo.log" "$name" || exit 1
finish_run
