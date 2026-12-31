#!/usr/bin/env bash
# #4588: the Signal bridge restores its refusal counts after a restart, expires old group administration records, and advertises every command in /help (#2958, #3935).
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,python3
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=${RUN_ISSUE:-4588}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(case "$(uname -s)" in Darwin) echo mac ;; *) uname -s | tr '[:upper:]' '[:lower:]' ;; esac)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4588 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

if [[ -n ${SIGNAL_CRATE:-} ]]; then
    crate_manifest="$SIGNAL_CRATE/Cargo.toml"
else
    copy_source ragon-rs contracts vectors tests || exit 1
    rm -f "$fixture/source/ragon-rs/Cargo.toml"
    crate_manifest="$fixture/source/ragon-rs/signal/Cargo.toml"
fi
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$fixture/target} CARGO_INCREMENTAL=0
jobs=${JOBS:-${CARGO_BUILD_JOBS:-4}}

for item in \
    "lib-groups-2958:--lib:groups::tests::bug_2958_retention_keeps_the_exact_thirty_day_boundary" \
    "lib-serve-2958a:--lib:serve::tests::bug_2958_a_declined_approval_and_a_full_queue_of_a_member_are_lines_with_the_role_member" \
    "lib-serve-2958b:--lib:serve::tests::bug_2958_a_request_on_a_thread_with_no_running_question_names_no_member" \
    "lib-strangers-2958:--lib:strangers::tests::bug_2958_replays_the_group_budget_and_expires_restored_rows" \
    "daemon-2958a:--test daemon:bug_2958_restart_keeps_the_hourly_refusal_log_limit" \
    "daemon-2958b:--test daemon:bug_2958_daemon_purges_old_group_admin_log_rows" \
    "daemon-2958c:--test daemon:bug_2958_the_running_daemon_sweeps_the_group_admin_log_again" \
    "daemon-3935:--test daemon:help_replies_with_the_command_list_and_names_desk_only_with_desk_work_on"; do
    slug=${item%%:*}; rest=${item#*:}; target=${rest%%:*}; name=${rest#*:}
    log="$RUN_EVIDENCE/$slug.log"
    cargo test --release -j "$jobs" --manifest-path "$crate_manifest" \
        $target "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name" || exit 1
done
finish_run
