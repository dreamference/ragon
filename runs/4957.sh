#!/usr/bin/env bash
# est_minutes=20 needs=none
# The messenger package (#4957): set-up without a signed-in user (#1147), an older Matrix direct chat (#2676), a bridge approval of an ended command (#4340), two pages (#1064). Linux or macOS.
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

check "Signal: setup when nobody is signed in" 1 signal --lib -- bug_1147
check "Matrix: older direct chat that somebody left" 1 chat --test matrix -- bug_2676

check "web: a bridge accepts a command only while it waits" 1 web --test server -- a_bridge_accepts_a_command_only_while_it_waits_to_run
if (cd "$copy/tree" && python3 -I -c 'import runpy; runpy.run_path("tests/test_docs_messengers_pairing.py")["test_the_pages_name_the_matrix_pairing_and_signal_groups"]()'); then
    echo "ok   docs: Matrix pairing and Signal groups"
else
    echo "FAIL docs: Matrix pairing and Signal groups"
    result=FAIL
fi

printf 'RUN-RESULT issue=4957 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)-$(uname -m)" "$head"
[ "$result" = PASS ]
