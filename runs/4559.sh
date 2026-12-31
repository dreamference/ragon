#!/usr/bin/env bash
# est_minutes=25 needs=none
# Messages from the bridges: cuts between whole characters (#4229), the card after a restart (#4230), pairing tries (#2627).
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

check "Signal: the first card after a restart" 1 signal --test daemon -- bug_4230
check "Signal: long prompt and task" 2 signal --lib -- bug_4229
check "web: long prompt" 1 web --lib -- bug_4229
check "Telegram: pairing tries" 2 chat --test telegram -- a_refused_service_key_is_not_a_wrong_telegram_code ten_wrong_codes_lock_telegram_pairing
check "Discord: pairing tries" 2 chat --test discord -- a_refused_service_key_is_not_a_wrong_discord_code ten_wrong_codes_lock_discord_pairing

printf 'RUN-RESULT issue=4559 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)-$(uname -m)" "$head"
[ "$result" = PASS ]
