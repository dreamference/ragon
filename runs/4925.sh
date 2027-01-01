#!/usr/bin/env bash
# est_minutes=60
# Update rollback, records, services and the desktop app (package #4925): #2028 with #1956, #4183, #1937,
# #2695, #4268, #4195, #4388, #4313, #4330.
# The tests of the committed head, in a copy of it. PARTS picks some: crates launcher; only both together can
# say PASS. On Windows (Git Bash) run it once as an administrator (#2028, #1956 and #2695 want that) and once with
# an ordinary account (#2695: the tests that cannot run there say so).
# Needs: Rust; for the launcher PYTHON with the repository's dev extras and CODEX, a checkout of the pinned
# Codex commit (default: the codex submodule). WORK keeps the build between runs; JOBS bounds it. The temporary
# folder is one under folders that nobody else can write (as /tmp is): the opened-file test asks for that.
set -uo pipefail
result=PASS complete='' head=unknown temporary='' tree=''
# Takes the link to the submodule out of the copy. On Windows it is a junction, and `rm -r` might follow it.
drop_codex() {
    [ -n "$tree" ] && [ -e "$tree/codex" ] || return 0
    if [ "$system" = windows ]; then cmd //c rmdir "$(cygpath -w "$tree/codex")"
    elif [ -L "$tree/codex" ]; then rm "$tree/codex"
    else rmdir "$tree/codex"; fi
}
# The last line comes however the run ends, and only a run that came to its end can say PASS.
finish() {
    trap - EXIT
    if ! drop_codex; then echo "left as it is: $temporary"
    elif [ -n "$temporary" ]; then rm -rf "$temporary"; fi
    [ -n "$complete" ] || { echo "FAIL the run ended before its end"; result=FAIL; }
    printf 'RUN-RESULT issue=4925 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)-$(uname -m)" "$head"
    if [ "$result" = PASS ]; then exit 0; fi
    exit 1 # a bare exit here would give the status from before the trap
}
trap finish EXIT
trap 'exit 1' INT TERM HUP
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
pin=$(git ls-tree HEAD codex | awk '{ print $3 }')
codex=${CODEX:-$PWD/codex}
python=${PYTHON:-python3}
case $(uname -s) in
MINGW* | MSYS* | CYGWIN*) system=windows ;;
*) system=unix ;;
esac
needed="crates launcher"
parts=${PARTS:-$needed}
temporary=$(mktemp -d) || exit 1
work=${WORK:-$temporary/work}
tree=$work/tree
export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export CARGO_BUILD_JOBS=${JOBS:-8} PYTHONPATH=$tree
mkdir -p "$work/home/.local/bin" || exit 1
export HOME=$work/home
drop_codex && rm -rf "$tree" && mkdir "$tree" && git archive HEAD | tar -x -m -C "$tree" || exit 1
# The export and the pinned V8 read the submodule there, in every part of the launcher.
drop_codex || exit 1
if [ "$system" = unix ]; then
    ln -sfn "$codex" "$tree/codex" || exit 1
else # a junction: an ordinary account may make no link
    cmd //c mklink //J "$(cygpath -w "$tree/codex")" "$(cygpath -w "$codex")" > /dev/null || exit 1
fi

fail() {
    echo "FAIL $*"
    result=FAIL
}
# run LOG COMMAND...: the command succeeds; its output stays in LOG.
run() {
    local log=$work/$1.log code=0
    shift
    "$@" > "$log" 2>&1 || code=$?
    grep -E '^test result: ' "$log"
    [ "$code" = 0 ] && return
    fail "exit $code: $*"
    grep -E '^(test .*FAILED|error)' "$log" | head -n 40
    tail -n "${TAIL:-60}" "$log"
}
# green LOG ITEM NAME...: every named test ran and passed. A name may carry its module (a::b::name).
green() {
    local log=$work/$1.log item=$2 name missing=
    shift 2
    for name in "$@"; do
        grep -Eq "^test ([a-z0-9_]+::)*$name \.\.\. ok[[:space:]]*\$" "$log" || missing+=" $name"
    done
    if [ -z "$missing" ]; then echo "ok   $item: $# tests"; else fail "$item: not green:$missing"; fi
}
# The crate by itself: without the launcher's manifest above it, which only the exported workspace can read.
crate() { (cd "$work/crates/update-rollback" && cargo test --target-dir "$work/target-crate" "$@"); }
watchdog() { (cd "$work/crates/watchdog" && cargo test --target-dir "$work/target-crate" "$@"); }
# The launcher in the exported Codex workspace, without the web page and the programs beside it.
export_workspace() {
    (cd "$tree" && "$python" - "$work/export") <<'PY'
import sys

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

sys.exit(not CodexBrandedBuilder.prepare_source(sys.argv[1]))
PY
}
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

# #2695: who may do everything gets no test skipped; an ordinary account on Windows is told which ones were.
skips() {
    local said
    said=$(grep -c 'skipped: the test at .* needs an administrator' "$work/crate.log")
    if [ "$system" = windows ] && ! net session > /dev/null 2>&1; then
        if [ "$said" -gt 0 ]; then echo "ok   #2695 ordinary account: $said tests said that they were skipped"
        else fail "#2695 ordinary account: no test said that it was skipped"; fi
    elif [ "$said" = 0 ]; then echo "ok   #2695 no test was skipped"
    else fail "#2695 $said tests were skipped, although this account may run them"; fi
}

lock=a_service_holds_its_lock_while_it_runs
# #2028: the second start got the lock in 3 of 5 runs once, so one green run says little.
drill() {
    local i said
    for ((i = 1; i <= 20; i++)); do
        said=$(crate --test services -- --exact "$lock" 2>&1) || { echo "$said"; echo "run $i of 20 failed"; return 1; }
        echo "$said"
        # Cargo is content with a filter that matches nothing.
        grep -Eq "^test $lock \.\.\. ok[[:space:]]*\$" <<< "$said" || { echo "run $i of 20 did not run its test"; return 1; }
    done
}

for part in $parts; do
    case $part in
    crates)
        rm -rf "$work/crates" && cp -R "$tree/ragon-rs" "$work/crates" && rm "$work/crates/Cargo.toml" || exit 1
        run crate crate --no-fail-fast
        green crate "#4183 a resumed rollback whose hold is refused" \
            a_resumed_rollback_whose_hold_is_refused_brings_the_installed_version_back
        green crate "#1956 a start during the undo" \
            stopping::tests::a_start_during_the_undo_starts_the_old_program
        skips
        if [ "$system" = windows ]; then
            run drill drill
            green drill "#2028 the lock of a running service, 20 times" "$lock"
        else
            green crate "#1937 the refusal names the command" \
                launchd::tests::a_running_agent_of_the_user_is_refused_with_the_command_that_stops_it
        fi
        # The watchdog's test of the rollback is built on this crate and on its test support.
        [ "$system" = windows ] || run watchdog watchdog --no-fail-fast
        ;;
    launcher)
        if [ "$(git -C "$codex" rev-parse HEAD)" != "$pin" ] || ! export_workspace; then
            fail "no exported workspace; CODEX must be at $pin"
            continue
        fi
        # The record's lines are counted also where the temporary folder's own name holds the word.
        mkdir -p "$temporary/folders"
        TMPDIR=$temporary/folders run launcher workspace -p ragon-launcher --lib -- \
            update::app_record_tests:: update_rollback::tests:: uninstall::venv:: \
            a_ragon_that_cannot_be_looked_at_is_refused_with_the_reason \
            an_update_of_a_node_without_an_install_record_begins_one
        green launcher "#4388 a record that cannot be looked at" \
            update::app_record_tests::a_record_or_an_app_that_cannot_be_looked_at_stays \
            update::app_record_tests::an_app_that_is_gone_still_takes_its_record_with_it
        green launcher "#4195 a setup that others can exchange" \
            update::app_record_tests::an_administrator_starts_no_setup_that_others_can_exchange
        # The others are tests of Unix alone.
        [ "$system" = unix ] || continue
        green launcher "#4313 only \"not found\" is not found" \
            node_update::tests::a_ragon_that_cannot_be_looked_at_is_refused_with_the_reason \
            mac_node_update::tests::a_ragon_that_cannot_be_looked_at_is_refused_with_the_reason \
            nothing_goes_while_the_home_folder_cannot_be_looked_at
        green launcher "#4268 a set-up with root's rights" \
            a_set_up_with_root_rights_does_not_take_the_app_from_a_record_that_others_can_write
        green launcher "#4330 a temporary folder called folders" \
            mac_node_update::tests::an_update_of_a_node_without_an_install_record_begins_one
        ;;
    whole-launcher) # not in the list above: every test of the launcher, in the workspace of the part before
        run whole-launcher workspace -p ragon-launcher --tests --no-fail-fast
        ;;
    *) fail "no part is called $part" ;;
    esac
done
for part in $needed; do
    [[ " $parts " == *" $part "* ]] || fail "the part $part did not run; the others are above"
done
[ "$system" = unix ] || echo "note: the launcher's tests of Unix alone (#4313, #4268, #4330) are not in this run"
[ "$system" = windows ] || echo "note: this run says nothing of Windows: the lock drill (#2028), its accounts (#2695) and its access lists (#4195) are owed there"
complete=yes
