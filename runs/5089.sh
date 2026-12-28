#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none
# tools=git,cargo,docker,python3.11
# covers: #5089, the red release dry run: every part is run and each must pass.
#   python   a pin through the primary's door, and node push on a real sshd in a container
#   guard    every test program with a main of its own is written to answer the listing (a test of the sources)
#   macos    the hosted macOS launcher job has room for a build without a cache (a workflow test)
#   nextest  those programs answer cargo-nextest's listing and run what they list
#   clippy   the Clippy step of the lint-watchdog job, as the workflow has it
#   sidecar  the build steps and the live sidecar gate of the search service workflow, as the workflow has them
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5089 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

part_python() {
    cd "$RUN_REPO"
    prepare_run_python
    export RAGON_SSHD_CONTAINER_TESTS=1 RAGON_REQUIRE_SSHD_CONTAINER=1
    local push=tests/test_node_pairing.py::test_node_push_with
    run_pytest 4 \
        tests/test_primary_door.py::test_node_primary_pins_a_primary_whose_model_port_is_closed \
        "${push}_a_one_time_password_is_interrupted_and_retried_on_a_real_sshd" \
        "${push}_an_existing_key_on_a_real_sshd_leaves_only_the_locked_key_added"
}

part_guard() {
    cd "$RUN_REPO"
    prepare_run_python
    run_pytest 1 tests/test_codex_test_runner.py::test_every_ragon_test_program_with_a_main_of_its_own_answers_nextests_listing
}

part_macos() {
    cd "$RUN_REPO"
    prepare_run_python
    run_pytest 1 tests/test_launcher_macos_workflow.py::test_the_time_limit_leaves_room_for_a_build_without_a_cache
}

# cargo-nextest lists every test program of the workspace before it runs one, and a program with a main of its
# own that does not answer the listing ends the run for all of them (exit 104).
part_nextest() {
    export_codex
    export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" HOME="$fixture/home"
    mkdir "$HOME"
    cd "$fixture/src/codex-rs"
    # The leaf crates are members of the export only once the release build lists them (the step
    # "Test the leaf ragon-rs crates" of release-build.yml): list the one tested here the same way.
    sed -i 's|^members = \[|members = [\n    "ragon/image-search",|' Cargo.toml
    local program package log step line args
    for program in ragon-delegate:programs ragon-safegit:programs ragon-node-locator:programs ragon-image-search:launcher; do
        package=${program%:*} log=$RUN_EVIDENCE/${program%:*}
        for step in list run; do
            args=()
            if [[ $step == list ]]; then args=(--list --format terse); fi
            cargo test -j4 -p "$package" --test "${program#*:}" -- ${args[@]+"${args[@]}"} \
                > "$log-$step.log" 2> "$log-$step.err" || {
                tail -n 40 "$log-$step.err" "$log-$step.log"
                return 1
            }
        done
        # The rule of cargo-nextest: a line of the listing ends in ": test", and there is at least one.
        if [[ ! -s $log-list.log ]] || grep -v ': test$' "$log-list.log"; then
            printf '%s\n' "$package does not answer the listing"
            return 1
        fi
        while IFS= read -r line; do
            grep -Fxq "test ${line%: test} ... ok" "$log-run.log" || { printf 'Not run: %s\n' "$line"; return 1; }
        done < "$log-list.log"
    done
}

# The source without codex, and the named steps of one job of a workflow as one script.
workflow_steps() {
    local workflow=$1 job=$2
    shift 2
    copy_source --exclude=.git --exclude=.venv --exclude=./codex .
    cd "$fixture/source"
    prepare_run_python
    python3 - "$workflow" "$job" "$fixture/steps" "$@" <<'PYTHON'
import sys
from pathlib import Path

import yaml

workflow, job, script, *required = sys.argv[1:]
steps = yaml.safe_load(Path(workflow).read_text(encoding="utf-8"))["jobs"][job]["steps"]
commands = []
for name in required:
    matches = [step.get("run") for step in steps if step.get("name") == name]
    if len(matches) != 1 or not isinstance(matches[0], str) or not matches[0].strip():
        sys.exit(f"Expected one runnable workflow step named {name!r}")
    commands.extend((f"echo '== {name} =='", matches[0]))
Path(script).write_text("\n".join(commands) + "\n", encoding="utf-8")
PYTHON
}

part_clippy() {
    workflow_steps .github/workflows/rust-lint.yml lint-watchdog 'Clippy (ragon-rs/watchdog)'
    # The toolchain the job installs.
    RUSTUP_TOOLCHAIN=1.95.0 bash --noprofile --norc -eo pipefail "$fixture/steps"
}

part_sidecar() {
    workflow_steps .github/workflows/search-service-conformance.yml conformance \
        'Move the launcher manifest aside' 'Build the fixture server' 'Build the ragon-search command' \
        'Build the web fixture server' 'Build the node supervisor' 'Fetch the shipped Forge image' \
        'Run the live sidecar gate'
    # Bound standalone builds as well as the rebuilds that the mutation controls launch.
    export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}
    python3 -m pip install --no-input -e '.[dev]' pytest 'psutil>=6' PyYAML
    bash --noprofile --norc -eo pipefail "$fixture/steps"
}

failed=
top=$fixture evidence=$RUN_EVIDENCE
for part in python guard macos nextest clippy sidecar; do
    mkdir -p "$top/$part" "$evidence/$part"
    # Not inside an `if`: there `set -e` would not end a part at its first failing command.
    set +e
    (
        set -e
        fixture=$top/$part RUN_EVIDENCE=$evidence/$part
        "part_$part"
    ) > "$evidence/$part.log" 2>&1
    rc=$?
    set -e
    if [[ $rc == 0 ]]; then
        printf 'PART %s PASS\n' "$part"
    else
        tail -n 30 "$evidence/$part.log"
        printf 'PART %s FAIL rc=%s\n' "$part" "$rc"
        failed="$failed $part"
    fi
done
[[ -z $failed ]] || exit 1
finish_run
