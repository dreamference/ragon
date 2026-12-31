#!/usr/bin/env bash
# est_minutes=12
# platform=linux
# needs=none
# scope=shared
# Requires the pinned Codex source, Python 3.11+ and Cargo. The advisor is a local stub.
# Pass --red-green on a checkout containing the test-only commits to verify the red controls.
set -u -o pipefail
fail() { exit 1; }
issue=4781
result=FAIL
head=unknown
fixture=
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
finish() {
    [[ -z "$fixture" ]] || rm -rf -- "$fixture"
    printf 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none\n' "$issue" "$result" "$platform" "$head"
}
trap finish EXIT
cd "$(dirname "$0")/.." || fail
head=$(git rev-parse HEAD) || fail
case ${1:-} in ""|--red-green) ;; *) fail ;; esac
fixture=$(mktemp -d) || fail
root=$PWD
names=(
    shell_created_files_are_reviewed_and_private_inputs_stay_out_of_the_diff
    a_turn_excludes_inherited_files_and_reviews_a_later_edit
    a_later_turn_reviews_pending_edits_only
    a_child_prompt_leaves_the_parent_review_pending
    old_untracked_files_do_not_trigger_a_review_without_a_prompt_snapshot
    a_changed_gitlink_with_an_empty_inner_list_is_reviewed
    a_moved_submodule_head_with_an_old_inner_edit_is_reviewed
    a_new_untracked_submodule_file_beside_an_old_edit_is_reviewed
)
subjects=(
    'Test advisor review of shell-created files (#4778)'
    'Test inherited files at the start of each advisor turn (#4781)'
    'test(advisor): review shell edits across turns'
    'test(advisor): spawn a reader after a parent edit'
    'test(advisor): date untracked edits without a mark'
    'test(advisor): cover edits inside dirty gitlinks'
    'test(advisor): cover edits inside dirty gitlinks'
    'test(advisor): cover edits inside dirty gitlinks'
)

python3 - "$root/codex/codex-rs/Cargo.toml" "$fixture/workspace.toml" <<'PY' || fail
import json
import sys
import tomllib
from pathlib import Path

versions = tomllib.loads(Path(sys.argv[1]).read_text())["workspace"]["dependencies"]
with Path(sys.argv[2]).open("w") as workspace:
    print('[workspace]\nresolver = "2"\nmembers = ["advise"]\nexclude = ["safegit", "airgapped"]\n[workspace.dependencies]', file=workspace)
    for name in ("libc", "reqwest", "serde_json", "sha2", "tempfile", "tokio", "toml"):
        given = versions[name]
        if isinstance(given, str):
            given = {"version": given}
        print(f"{name} = {{ " + ", ".join(f"{key} = {json.dumps(value)}" for key, value in given.items()) + " }", file=workspace)
PY

stage() {
    local commit=$1
    rm -rf -- "$fixture/tree" || fail
    mkdir "$fixture/tree" &&
        git archive "$commit" ragon-rs | tar -xm -C "$fixture/tree" &&
        cp "$fixture/workspace.toml" "$fixture/tree/ragon-rs/Cargo.toml" &&
        cp "$root/codex-patches/Cargo.lock" "$fixture/tree/ragon-rs/Cargo.lock"
}

probe() {
    local test=$1 log=$2
    (cd "$fixture/tree/ragon-rs" &&
        CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 cargo test -j "${CARGO_BUILD_JOBS:-4}" \
            -p ragon-advise --test hooks "$test" -- --exact) >"$log" 2>&1
    local status=$?
    tail -n 16 "$log"
    return "$status"
}

red=0
case ${1:-} in
    --red-green)
        for i in "${!names[@]}"; do
            commit=$(git log -1 --format=%H --fixed-strings --grep="${subjects[$i]}") || fail
            [[ -n "$commit" ]] || fail
            stage "$commit" || fail
            if probe "${names[$i]}" "$fixture/red.log"; then
                exit 1
            fi
            grep -Fxq "test ${names[$i]} ... FAILED" "$fixture/red.log" || fail
            red=$((red + 1))
        done
        ;;
    "") red='not requested' ;;
    *) exit 1 ;;
esac

stage "$head" || fail
green=0
for i in "${!names[@]}"; do
    probe "${names[$i]}" "$fixture/green.log" || fail
    grep -Fxq "test ${names[$i]} ... ok" "$fixture/green.log" || fail
    green=$((green + 1))
done
printf 'Advisor regressions: red=%s green=%d\n' "$red" "$green"
result=PASS
