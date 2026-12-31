#!/usr/bin/env bash
# est_minutes=45 needs=none platform=linux scope=platform-specific kit=none
# The programs from an ordinary Windows account, as far as a Linux host can show it: one home folder, a
# process that may not be opened, an app that could not be looked for, the versions of a patch release,
# skill links without the right to make them, copies that are whole or absent. The Windows half is
# runs/4938.ps1. Web sessions under the service's account (#3791) are no part of it. A Linux build host with
# the pinned submodule, the development Python environment and Cargo; nothing outside is asked.
# PARTS="python rust" runs a part; PYTHON names the interpreter; WORK_DIR keeps the export and the logs.
set -euo pipefail

# Whatever fails from here on ends with a receipt.
head=${RUN_HEAD:-unknown} platform=linux work=
python=${PYTHON:-python}
parts=${PARTS:-python rust}
finish() {
    local status=$? result=FAIL
    if (( status == 0 )) && [[ " $parts " == *" python "* && " $parts " == *" rust "* ]]; then result=PASS; fi
    if (( status == 0 )) && [[ $result == FAIL ]]; then echo "The part that ran ($parts) is green; the result needs both."; fi
    if [[ -z ${WORK_DIR:-} && -n $work ]] && ! rm -rf -- "$work"; then echo "Could not remove $work"; result=FAIL; fi
    echo "RUN-RESULT issue=4938 result=$result platform=$platform head=$head needs=none"
    if [[ $result == FAIL ]]; then exit 1; fi
}
trap finish EXIT
cd "$(dirname "$0")/.."
[[ $(uname -s) == Linux && ${RUN_PLATFORM:-linux} == linux ]]
head=$(git rev-parse HEAD)
work=${WORK_DIR:-$(mktemp -d)}

if [[ " $parts " == *" python "* ]]; then
    "$python" -m pytest -q -p no:cacheprovider --basetemp "$work/pytest" \
        tests/test_one_home_on_windows.py tests/test_primary_watchdog_packaging.py \
        tests/test_node_monitor_crate.py tests/test_ragon_rs_small_workspaces.py \
        tests/test_standalone_crate_staging.py \
        tests/test_release_asset_downloader.py
fi

if [[ " $parts " == *" rust "* ]]; then
    # The checkout under test, exported into the pinned workspace.
    "$python" - "$work" <<'PY'
from pathlib import Path
import shlex
import sys
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as Builder
from dreamference.runner.codex_test_runner import CodexTestRunner

work = Path(sys.argv[1])
export = str(work / "source")
if not (Builder.prepare_source(export) and CodexTestRunner.apply_test_overlay(export)):
    sys.exit("Could not export the pinned workspace")
v8 = Builder.fetch_rusty_v8(export)
if not v8:
    sys.exit("Could not prepare the workspace's V8 inputs")
lines = [f"export {name}={shlex.quote(str(value))}\n" for name, value in v8.items()]
(work / "cargo-env").write_text("".join(lines))
PY
    source "$work/cargo-env"
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
    # One call: the crates build side by side. Every filter has to match a green test.
    filters=(a_process_that_may_not_be_opened_is_alive
        an_app_that_could_not_be_looked_for_counts_as_running
        an_idle_daemon_of_the_installed_release_is_known_as_that
        a_daemons_version_is_shown_as_its_own_program_shows_it
        the_installed_ragon_is_named_without_the_verbatim_prefix
        a_name_that_leads_to_another_file_keeps_the_verbatim_prefix
        the_script_finds_the_installed_ragon_first_on_its_path
        a_link_this_session_may_not_follow_is_named
        bundle_installs_a_file_link_when_symlink_privilege_is_missing
        zip_installs_a_link_chain_when_symlink_privilege_is_missing
        a_local_folder_installs_a_file_link_when_symlink_privilege_is_missing
        zip_refuses_entries_below_a_link_awaiting_a_copy
        # One home folder where HOME and the profile differ, through each program's own way in.
        a_download_is_saved_under_the_one_home_folder
        the_state_is_in_the_one_home_folder the_store_is_in_the_one_home_folder
        from_process_reads_each_variable_and_ignores_empty_or_unparsable_ones
        a_tilde_is_the_one_home_folder the_jobs_folder_is_in_the_one_home_folder
        the_nodes_folders_go_by_programdata_on_windows_and_by_the_one_home_elsewhere
        the_sign_in_asks_the_primary_of_the_one_home_folder)
    (cd "$work/source/codex-rs" && cargo test --release --no-fail-fast --lib \
        --test auth_provider --test tls --test notice_add --test env_ask --test home --test job_plumbing --test one_home \
        -p ragon-launcher -p ragon-skills -p ragon-supervisor -p ragon-browser -p ragon-names -p ragon-node-monitor \
        -p ragon-advise -- "${filters[@]}") 2>&1 | tee "$work/cargo.log"
    for name in "${filters[@]}"; do
        grep -Eq "^test ([a-z0-9_]+::)*$name \.\.\. ok$" "$work/cargo.log" || { echo "No green test for $name"; exit 1; }
    done
fi
