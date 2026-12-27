#!/usr/bin/env bash
# est_minutes=10
# Look-alike letters are written out on a card, and a long command is still cut at the longest fitting start.
# The tests of the committed head, in a copy of it. CARGO_TARGET_DIR keeps the build between runs; JOBS bounds it.
# The copy's files are dated now (tar -m): with their commit's time, cargo would reuse the build of a later commit.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
jobs=${JOBS:-8}
copy=$(mktemp -d) || exit 1
trap 'rm -rf "$copy"' EXIT
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$copy/target}
result=PASS

# check NAME EXPECTED CRATE ARGS...: cargo test succeeds and says that exactly EXPECTED tests passed.
check() {
    local name=$1 expected=$2 crate=$3 passed
    shift 3
    if ! (cd "$copy/tree/ragon-rs/$crate" && cargo test -j "$jobs" "$@") > "$copy/out" 2>&1; then
        passed=failed
    else
        passed=$(grep -oE '^test result: ok\. [0-9]+ passed' "$copy/out" | awk '{ n += $4 } END { print n + 0 }')
    fi
    if [ "$passed" = "$expected" ]; then
        echo "ok   $name: $passed tests"
    else
        echo "FAIL $name: $passed, expected $expected"
        tail -n 40 "$copy/out"
        result=FAIL
    fi
}

mkdir "$copy/tree" && git archive HEAD | tar -x -m -C "$copy/tree" || exit 1
# The launcher's manifest is for the Codex export; these crates are built on their own.
rm -f "$copy/tree/ragon-rs/Cargo.toml"

check "written out" 1 log --lib -- bug_4286
check "command preview" 1 chat --lib -- command_card_does_not_cut_short
check "cut inside a character" 1 chat --test groups -- bug_2957_a_direct_chats_command

printf 'RUN-RESULT issue=4286 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)-$(uname -m)" "$head"
[ "$result" = PASS ]
