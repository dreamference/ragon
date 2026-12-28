#!/usr/bin/env bash
# est_minutes=12
# needs=none
# platform=linux
# scope=shared
# kit=none
# The advisor's reviews, its skip key, its line in the desktop app and its tests on other systems (package #4916).
# Needs python with the test requirements, cargo, npm and the pinned codex checkout. A test that did not run is a failure.
# Not in it: the terminal app's own test of the key (`alt_s_skips_an_advisor_wait_and_nothing_else`), which needs the
# exported Codex workspace, and what only a Mac or Windows shows (runs/4916-other-systems.sh).
set -u
cd "$(dirname "$0")/.." || exit 1
root=$PWD
head=$(git rev-parse HEAD) || exit 1
fixture=$(mktemp -d) || exit 1
trap 'rm -rf -- "$fixture"' EXIT
result=FAIL
status=1

# show LOG: the end of a log, and what failed.
show() { grep -E '^(FAILED|ERROR|error|test .*FAILED)' "$1" | head -n 20; tail -n 8 "$1"; }

python_part() {
    local log=$fixture/python.log help=tests/test_advisor_command.py::test_the_help_of_the_advisor_is_otherwise_as_it_was
    python -m pytest -q -rs -p no:cacheprovider \
        tests/test_advisor_real.py::test_a_question_that_asks_for_no_more_is_thought_through_at_low_effort \
        tests/test_advisor_real.py::test_advisor_effort_reaches_stage \
        tests/test_advisor_real.py::test_a_mac_is_asked_for_the_start_of_a_process_whatever_the_path_holds \
        tests/test_advisor_two_boxes.py::test_a_port_that_another_process_took_meanwhile_does_not_stop_the_setup \
        tests/test_codex_branded_builder.py::test_the_patches_stay_small "$help" > "$log" 2>&1
    local rc=$?
    show "$log"
    [[ $rc == 0 ]] && grep -Eq '^12 passed, 1 xfailed' "$log" || return 1

    # The same help test where the product takes this system for Windows, as it is there.
    cat > "$fixture/windows_view.py" <<'PY'
import sys


def pytest_configure():
    from dreamference.cli import advisor_command, dreamference_cli_controller

    for module in (advisor_command, dreamference_cli_controller):
        module._WINDOWS = sys.platform
PY
    PYTHONPATH=$fixture:$root python -m pytest -q -rs -p no:cacheprovider -p windows_view "$help" > "$log" 2>&1
    rc=$?
    show "$log"
    [[ $rc == 0 ]] && grep -Eq '^6 passed' "$log"
}

# ran LOG NAME...: every named test passed.
ran() {
    local log=$1 name
    shift
    for name in "$@"; do
        grep -Eq "^test (.*::)?$name \.\.\. ok$" "$log" || { echo "did not pass: $name"; return 1; }
    done
}

rust_part() {
    # The crate needs its neighbours and the versions of the Codex workspace, not the launcher.
    local log=$fixture/rust.log crates=$fixture/tree/ragon-rs
    cp codex-patches/Cargo.lock "$crates/Cargo.lock" || return 1
    python - "$crates" codex/codex-rs/Cargo.toml > "$fixture/Cargo.toml" <<'PY' || return 1
import json
import sys
import tomllib
from pathlib import Path

crates = Path(sys.argv[1])
versions = tomllib.loads(Path(sys.argv[2]).read_text())["workspace"]["dependencies"]
others = sorted(each.parent.name for each in crates.glob("*/Cargo.toml") if each.parent.name != "advise")
print(f'[workspace]\nresolver = "2"\nmembers = ["advise"]\nexclude = {json.dumps(others)}\n[workspace.dependencies]')
for name in ("libc", "reqwest", "serde_json", "sha2", "tempfile", "tokio", "toml"):
    given = versions[name] if isinstance(versions[name], dict) else {"version": versions[name]}
    print(f"{name} = {{ " + ", ".join(f"{key} = {json.dumps(value)}" for key, value in given.items()) + " }")
PY
    mv "$fixture/Cargo.toml" "$crates/Cargo.toml"
    (cd "$crates" && CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 \
        cargo test -j "${CARGO_BUILD_JOBS:-4}" -p ragon-advise --no-fail-fast) > "$log" 2>&1
    local rc=$?
    show "$log"
    # This test holds git at a pipe in a way that only Linux has.
    local slow_git=
    [[ $(uname -s) != Linux ]] || slow_git=a_slow_git_holds_the_start_of_a_session_for_two_seconds_at_most
    [[ $rc == 0 ]] && ran "$log" \
        a_refused_patch_is_no_change_to_review \
        an_edit_from_before_the_session_is_no_change_to_review \
        an_inherited_edit_of_the_same_second_is_no_change_to_review \
        an_inherited_deletion_is_no_change_to_review_when_its_folder_is_written \
        an_edit_of_the_session_is_reviewed_beside_inherited_changes \
        an_edit_of_a_session_that_began_clean_is_reviewed \
        a_commit_of_the_inherited_changes_is_no_change_to_review \
        only_the_first_start_of_a_session_takes_the_changes_as_inherited \
        an_edit_in_a_submodule_that_was_changed_before_is_reviewed \
        $slow_git \
        hooks_are_registered_only_for_a_resolved_advisor_and_a_level_that_is_not_off \
        commands_that_differ_inside_quotes_are_not_one_failing_command \
        a_skip_ends_the_wait_of_the_session_that_asked_for_it_only \
        the_status_of_a_node_nobody_asks_is_what_the_desktop_app_reads
}

desktop_part() {
    local app log=$fixture/desktop.log
    export ELECTRON_SKIP_BINARY_DOWNLOAD=1
    for app in electron ui; do
        (cd "$fixture/tree/desktop/$app" && npm ci --ignore-scripts --no-audit --no-fund &&
            npx vitest run src/advisor.test.ts --reporter=verbose) > "$log" 2>&1
        local rc=$?
        show "$log"
        [[ $rc == 0 ]] || return 1
        case $app in
            electron) [[ $(grep -c 'is off for a node that no session here asks' "$log") == 2 ]] || return 1 ;;
            ui) grep -q 'says that the node is not set up here, in every language' "$log" || return 1 ;;
        esac
    done
}

mkdir "$fixture/tree" && git archive HEAD desktop ragon-rs | tar -x -m -C "$fixture/tree" || exit 1
failed=0
for part in python rust desktop; do
    if "${part}_part"; then echo "$part: passed"; else echo "$part: FAILED"; failed=1; fi
done
if [[ $failed == 0 ]]; then
    result=PASS
    status=0
fi
printf 'RUN-RESULT issue=4916 result=%s platform=%s head=%s needs=none\n' \
    "$result" "${RUN_PLATFORM:-$(uname -s)}" "$head"
exit "$status"
