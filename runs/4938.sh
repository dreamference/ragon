#!/usr/bin/env bash
# est_minutes=45
# The programs from an ordinary Windows account, as far as a Linux host can show it: one home rule, a
# process that may not be opened, an app that could not be looked for, the versions of a patch release,
# skill links without the right to make them, copies that are whole or absent. The Windows half is
# runs/4938.ps1. A Linux build host with
# the pinned submodule, the development Python environment and Cargo; nothing outside is asked.
# PARTS="python rust" runs a part; PYTHON names the interpreter; WORK_DIR keeps the export and the logs.
set -euo pipefail

cd "$(dirname "$0")/.."
root=$PWD
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
python=${PYTHON:-python}
parts=${PARTS:-python rust}
work=${WORK_DIR:-$(mktemp -d)}
finish() {
    local status=$? result=FAIL
    if (( status == 0 )) && [[ " $parts " == *" python "* && " $parts " == *" rust "* ]]; then result=PASS; fi
    if (( status == 0 )) && [[ $result == FAIL ]]; then echo "The part that ran ($parts) is green; the result needs both."; fi
    if [[ -z ${WORK_DIR:-} ]]; then rm -rf -- "$work"; fi
    echo "RUN-RESULT issue=4938 result=$result platform=$platform head=$head needs=none"
    if [[ $result == FAIL ]]; then exit 1; fi
}
trap finish EXIT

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
    # One call: the two crates build side by side. Every filter has to match a green test.
    filters=(a_process_that_may_not_be_opened_is_alive
        an_app_that_could_not_be_looked_for_counts_as_running
        a_patch_releases_daemon_has_the_installed_version a_version_is_compared_in_its_shown_form
        the_installed_ragon_is_named_without_the_verbatim_prefix
        a_link_this_session_may_not_follow_is_named
        bundle_installs_a_file_link_when_symlink_privilege_is_missing
        zip_installs_a_link_chain_when_symlink_privilege_is_missing
        a_local_folder_installs_a_file_link_when_symlink_privilege_is_missing
        zip_refuses_entries_below_a_link_awaiting_a_copy)
    (cd "$work/source/codex-rs" && cargo test --release --no-fail-fast --lib \
        -p ragon-launcher -p ragon-skills -- "${filters[@]}") 2>&1 | tee "$work/cargo.log"
    for name in "${filters[@]}"; do
        grep -Eq "^test .*$name.* ok$" "$work/cargo.log" || { echo "No green test for $name"; exit 1; }
    done
fi
