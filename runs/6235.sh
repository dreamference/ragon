#!/usr/bin/env bash
# Tracker #6235: a timed-out Git call ends what Git started, in Desk undo and in the chat diff.
# Windows only (Git Bash, Git for Windows, cargo). Temporary folders only; no model or service.
# est_minutes=15 needs=none platform=windows scope=windows
set -uo pipefail

result=FAIL
work=
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
case $(uname -s) in MINGW* | MSYS*) platform=windows ;; Darwin) platform=mac ;; *) platform=linux ;; esac
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || cat "$repo/.ragon-commit" 2>/dev/null || echo unknown)}

finish() {
    local rc=1
    trap - EXIT
    [[ -n $work ]] && rm -rf -- "$work"
    [[ $result == PASS ]] && rc=0
    printf 'RUN-RESULT issue=6235 result=%s platform=%s head=%s needs=none\n' "$result" "${RUN_PLATFORM:-$platform}" "$head"
    exit "$rc"
}
trap finish EXIT
trap 'exit 1' TERM HUP INT

# The tests exist on Windows alone: elsewhere there is nothing to prove.
[[ $platform == windows ]] || { echo "runs/6235.sh: run it on Windows" >&2; exit 1; }
work=$(mktemp -d) || exit 1
# These crates stand alone, and the launcher's manifest above them does not load without Codex:
# build a copy without it, as CI moves it aside.
(cd "$repo" && tar -cf - --exclude=target ragon-rs) | tar -xf - -C "$work" || exit 1
rm -f "$work/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$work/target}

# A name that matches no test would pass as well: each must run its one test.
one() {
    cargo test -j "${RUN_CARGO_JOBS:-4}" --manifest-path "$work/ragon-rs/$1/Cargo.toml" --lib -- --exact "$2" 2>&1 |
        tee "$work/$1.log" || return 1
    grep -q '^test result: ok\. 1 passed' "$work/$1.log"
}
one desk undo::git_store::git_reader_tests::git_reader_timeout_ends_the_descendant_on_windows &&
    one web chat_repos::tests::a_timed_out_diff_ends_the_program_git_started &&
    result=PASS
