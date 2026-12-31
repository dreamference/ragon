#!/usr/bin/env bash
# est_minutes=20 platform=linux
# Telegram starts and resumes polling when the air gap turns off.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
jobs=${JOBS:-8}
copy=$(mktemp -d) || exit 1
trap 'rm -rf "$copy"' EXIT
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$copy/target}
result=PASS
checks_run=0

# check NAME EXPECTED COMMAND...: the command succeeds and says that exactly EXPECTED tests passed.
check() {
    local name=$1 expected=$2 passed
    shift 2
    checks_run=$((checks_run + 1))
    if ! "$@" > "$copy/out" 2>&1; then
        passed=failed
    else
        passed=$(sed 's/\x1b\[[0-9;]*m//g' "$copy/out" | grep -oE '(^test result: ok\. |^ *Tests +|^)[0-9]+ passed' | grep -oE '[0-9]+' \
            | awk '{ n += $1 } END { print n + 0 }')
    fi
    if [ "$passed" = "$expected" ]; then
        echo "ok   $name: $passed tests"
    else
        echo "FAIL $name: $passed, expected $expected"
        tail -n 40 "$copy/out"
        result=FAIL
    fi
}

crate() { (cd "$copy/tree/ragon-rs/$1" && shift && cargo test -j "$jobs" "$@"); }
mkdir "$copy/tree" && git archive HEAD ragon-rs | tar -xm -C "$copy/tree" || exit 1
# Test the bridge crate beside its dependencies without building the launcher.
rm -f "$copy/tree/ragon-rs/Cargo.toml"

check startup 1 crate chat --test telegram telegram_started_in_the_air_gap_begins_when_it_goes_off -- --exact
check resume 1 crate chat --test telegram telegram_stops_polling_while_the_air_gap_is_on -- --exact

if [ "$checks_run" -ne 2 ]; then
    echo "FAIL bridge checks: ran $checks_run of 2 steps"
    result=FAIL
fi

platform=${RUN_PLATFORM:-$(uname -s)-$(uname -m)}
printf 'RUN-RESULT issue=6342 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
