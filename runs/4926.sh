#!/usr/bin/env bash
# est_minutes=45 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,git
# Update, VERSION, delegate and installer safety (package #4926): #1905, #2919 with #2454, #2615, #2703,
# #2617, #2704, #3731, #2725, #2976.
# The tests of the committed head, in a copy of it. PARTS picks some: python crates launcher.
# Needs: PYTHON with the repository's dev extras; for the other parts Rust and CODEX, a checkout of the
# pinned Codex commit (default: the codex submodule). WORK keeps the build between runs; JOBS bounds it.
# Each group names how many tests are built on Linux, macOS and native Windows. None on a platform is said
# as "n/a": install.sh is not for Windows, install.ps1 writes no VERSION file, and the flock and delegate
# repair cases are Linux's.
set -uo pipefail
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)} || exit 1
cd "$repo" || exit 1
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null)}
[ -n "$head" ] || exit 1
pin=$(git -C "$repo" ls-tree HEAD codex 2>/dev/null | awk '{ print $3 }')
codex=${CODEX:-$repo/codex}
python=${RUN_PYTHON:-${PYTHON:-python3}}
parts=${PARTS:-python crates launcher}
temporary=$(mktemp -d) || exit 1
trap 'rm -rf "$temporary"' EXIT
work=${WORK:-$temporary/work}
tree=$work/tree
export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export CARGO_BUILD_JOBS=${JOBS:-8} PYTHONPATH=$tree
mkdir -p "$work/home/.local/bin" || exit 1
export HOME=$work/home
rm -rf "$tree" && mkdir "$tree" || exit 1
if git -C "$repo" rev-parse --git-dir >/dev/null 2>&1; then
    git -C "$repo" archive HEAD | tar -x -m -C "$tree" || exit 1
else
    (cd "$repo" && tar --exclude=./codex --exclude=node_modules --exclude=target -cf - .) |
        tar -x -m -C "$tree" && chmod -R u+rwX "$tree" || exit 1
fi
result=PASS
case $(uname -s) in
Linux*) column=1 system=Linux default_platform=linux ;;
Darwin*) column=2 system=macOS default_platform=mac ;;
MINGW* | MSYS* | CYGWIN*) column=3 system=Windows default_platform=windows ;;
*) echo "FAIL no expected counts for $(uname -s)" && column=1 system=unknown default_platform=unknown result=FAIL ;;
esac
run_platform=${RUN_PLATFORM:-$default_platform}

# check NAME LINUX MACOS WINDOWS COMMAND...: the command succeeds, and exactly as many tests passed as are
# built on this platform.
check() {
    local name=$1 counts=("$2" "$3" "$4") expected passed code=0
    shift 4
    expected=${counts[column - 1]}
    if [ "$expected" = 0 ]; then
        echo "n/a  $name: not on $system"
        return
    fi
    "$@" > "$temporary/out" 2>&1 || code=$?
    passed=$(sed -nE 's/^(test result: ok\. |=* *)?([0-9]+) passed.*/\2/p' "$temporary/out" |
        awk '{ n += $1 } END { print n + 0 }')
    if [ "$code" = 0 ] && [ "$passed" = "$expected" ]; then
        echo "ok   $name: $passed tests"
    else
        echo "FAIL $name: exit $code, $passed passed, expected $expected"
        grep -E '^(test .*FAILED|FAILED |ERROR |error|SKIPPED )' "$temporary/out" | head -n 40
        tail -n "${TAIL:-60}" "$temporary/out"
        result=FAIL
    fi
}
pytests() { (cd "$tree" && "$python" -m pytest -q -rs -p no:cacheprovider "$@"); }
# A crate by itself: without the launcher's manifest above it, which only the exported workspace can read.
crate() {
    local folder=$1
    shift
    rm -rf "$work/crates" && cp -R "$tree/ragon-rs" "$work/crates" && rm "$work/crates/Cargo.toml" || return
    (cd "$work/crates/$folder" && cargo test --target-dir "$work/target-$folder" --no-fail-fast "$@")
}
# The launcher in the exported Codex workspace, without the web page and the programs beside it.
export_workspace() {
    (cd "$tree" && "$python" - "$work/export") <<'PY'
import sys

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

sys.exit(not CodexBrandedBuilder.prepare_source(sys.argv[1]))
PY
}
launcher() { workspace -p ragon-launcher --lib -- "$@"; }
# `cargo test` there, of the package the arguments name.
workspace() {
    (cd "$tree" && "$python" - "$work/export" "$work/target" "$@") <<'PY'
import os
import subprocess
import sys

from dreamference.runner.codex_branded_builder import RELEASE_PROFILE_OVERRIDES, CodexBrandedBuilder

export, target, *wanted = sys.argv[1:]
v8 = CodexBrandedBuilder.fetch_rusty_v8(export)
if not v8:
    sys.exit("no V8")
command = ["cargo", "test", "--release", "--target-dir", target, *wanted]
environment = {**os.environ, **v8, **RELEASE_PROFILE_OVERRIDES}
sys.exit(subprocess.run(command, cwd=f"{export}/codex-rs", env=environment, check=False).returncode)
PY
}

for part in $parts; do
    case $part in
    python)
        check "#2615 install.sh writes through no link" 16 12 0 pytests tests/test_install_sh_links.py \
            tests/test_install_sh_venv_folder.py::test_a_link_at_the_name_that_marks_a_folder_as_ours_is_refused
        check "#2703 and #2617 the locks of install.sh" 10 0 0 pytests tests/test_install_sh_lock.py
        ;;
    crates)
        check "#2454 VERSION names the version that runs" 6 6 0 crate update-rollback --test version_file
        check "#3731 the archive's own list stays in the tree" 1 1 1 crate node-package --lib -- \
            the_tree_keeps_the_archives_own_list
        check "#3731 a failed unpacking takes back what it made" 2 2 1 crate node-package --lib -- \
            a_bad_last_member_leaves_the_tree what_lies_at_a_name_of_the_archive
        check "#2454 an interrupted or unsynced VERSION" 3 4 0 crate update-rollback --lib -- version_file::tests
        ;;
    launcher)
        if [ ! -e "$codex/.git" ] && [ -f "$tree/.gitmodules" ]; then
            tag=$(PYTHONPATH="$tree" "$python" -c \
                'from dreamference.runner.codex_branded_builder import CODEX_RELEASE_TAG as t; print(t)')
            url=$(git config -f "$tree/.gitmodules" submodule.codex.url)
            codex=$work/codex
            rm -rf "$codex" && git init -q "$codex" &&
                git -C "$codex" fetch -q --depth 1 "$url" "refs/tags/$tag" &&
                git -C "$codex" checkout -q --detach FETCH_HEAD || true
        fi
        rm -rf "$tree/codex" 2>/dev/null
        ln -sfn "$codex" "$tree/codex"
        if { [ -n "$pin" ] && [ "$(git -C "$codex" rev-parse HEAD 2>/dev/null)" != "$pin" ]; } ||
            ! [ -e "$codex/.git" ] || ! export_workspace; then
            echo "FAIL no exported workspace; CODEX must match ${pin:-the release tag}"
            result=FAIL
            continue
        fi
        check "#1905 the delegate" 2 0 0 launcher \
            an_update_with_nothing_due_brings_a_delegate_that_is_missing_or_was_left_behind \
            a_delegate_that_the_lists_and_the_release_do_not_agree_on_ends_the_update
        check "#1905 the delegate says its release" 1 1 1 workspace -p ragon-delegate --test commands -- \
            version_names_the_release_the_program_was_built_as
        check "#2919 and #2454 VERSION" 2 1 0 launcher \
            an_update_names_the_version_at_its_own_place_beside_a_record_that_is_not_its_own \
            version_names_the_version_that_starts_after_an_update_and_a_rollback
        check "#2704 a launcher that never answers" 1 0 0 launcher \
            a_launcher_that_never_says_its_version_does_not_hold_up_the_update
        check "#3731 a sidecar that is gone" 1 1 1 launcher \
            a_node_that_lost_a_whole_sidecar_or_a_part_of_one_is_due_for_the_archive_again
        check "#2725 a folder beside bin that cannot be written" 1 1 0 launcher \
            an_update_that_cannot_write_beside_bin_keeps_a_version_that_the_uninstall_knows
        # The record's lines are counted also where the temporary folder's own name holds the word.
        mkdir -p "$temporary/folders"
        TMPDIR=$temporary/folders check "#2976 a temporary folder called folders" 1 1 0 launcher \
            an_update_of_a_node_without_an_install_record_begins_one
        ;;
    esac
done

printf 'RUN-RESULT issue=4926 result=%s platform=%s head=%s needs=none\n' "$result" "$run_platform" "$head"
[ "$result" = PASS ]
