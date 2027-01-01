#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none tools=git,python3.11,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6506 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ -z ${RUN_CODEX_WORKSPACE:-} ]]; then
    export_codex || exit 1
    RUN_CODEX_WORKSPACE="$fixture/src/codex-rs"
fi
cd "$RUN_CODEX_WORKSPACE"
for file in src/lib.rs src/code_index.rs unsaved_defaults.rs tests/launcher_entry.rs; do
    cmp "$RUN_REPO/ragon-rs/$file" "ragon/$file"
done
run() { # target, test
    local log="$RUN_EVIDENCE/${2##*::}.log"
    cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p ragon-launcher $1 -- --exact "$2" 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$2"
}
# A whole session start with a read-only file, then the same start with the file writable.
run "--test launcher_entry" a_session_starts_with_a_read_only_config
# A profile's and a trusted project's own settings win over the launcher's defaults, as with a writable file.
run "--test launcher_entry" a_profile_wins_over_the_defaults_of_a_read_only_config
run "--test launcher_entry" a_trusted_project_wins_over_the_defaults_of_a_read_only_config
# A server starts outside the project; its thread names it.
run "--test launcher_entry" a_trusted_thread_wins_over_the_defaults_of_a_read_only_config
# What follows `--` is the prompt and moves no session to another folder.
run "--test launcher_entry" a_prompt_does_not_change_the_read_only_config_project
run --lib code_index::tests::the_last_directory_flag_wins
run --lib tests::the_windows_sandbox_of_an_unsaved_config_leaves_the_choice_to_a_profile
run "--test launcher_entry" a_read_only_config_names_what_it_keeps_switched_off
run --lib tests::a_run_of_an_unsaved_config_is_given_nothing_that_opens_the_sandbox
run --lib tests::startup_explains_how_to_use_a_read_only_config
finish_run
