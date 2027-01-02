#!/usr/bin/env bash
# est_minutes=15
# What a delegated run leaves behind on macOS, beside programs that are not the run's.
# The delegate's tests of the committed head, in a copy of it. macOS only: nothing is shown elsewhere.
# WORK keeps the build between runs; JOBS bounds it.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD 2>/dev/null) || head=unknown
system=$(uname -s)
finish() {
    printf 'RUN-RESULT issue=5273 result=%s platform=%s-%s head=%s needs=none\n' "$1" \
        "$(echo "$system" | tr 'A-Z' 'a-z' | sed 's/darwin/macos/')" "$(uname -m)" "$head"
    [ "$1" = PASS ]
    exit
}
if [ "$system" != Darwin ]; then
    echo "FAIL these tests run on macOS only"
    finish FAIL
fi
[ "$head" != unknown ] || finish FAIL
temporary=$(mktemp -d) || finish FAIL
trap 'rm -rf "$temporary"' EXIT
work=${WORK:-$temporary/work}
tree=$work/tree
export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export CARGO_BUILD_JOBS=${JOBS:-8}
mkdir -p "$work/home" || finish FAIL
export HOME=$work/home
rm -rf "$tree" && mkdir "$tree" && git archive HEAD | tar -x -m -C "$tree" || finish FAIL
# The crate builds on its own; the release's versions.
cp "$tree/codex-patches/Cargo.lock" "$tree/ragon-rs/delegate/Cargo.lock" || finish FAIL
printf '\n[workspace]\n' >> "$tree/ragon-rs/delegate/Cargo.toml"

result=PASS
log=$temporary/out
# The two targets that hold these tests. `unreadable_processes` fails on the base this
# was restacked on, with or without this change (tracker #6125).
(cd "$tree/ragon-rs/delegate" && cargo test --no-fail-fast --lib --test other_rights --target-dir "$work/target") > "$log" 2>&1 || result=FAIL
for test in a_strangers_program_neither_stops_a_run_nor_is_ended_on_macos \
    what_a_run_left_beside_a_strangers_program_is_ended_or_named_on_macos \
    a_program_of_this_process_started_beside_a_run_is_not_the_runs_on_macos \
    a_program_with_other_rights_that_a_run_left_is_ended_or_named; do
    if ! grep -Eq "^test (.*::)?$test \.\.\. ok" "$log"; then
        echo "FAIL did not pass: $test"
        result=FAIL
    fi
done
if [ "$result" = FAIL ]; then
    grep -E '^(test .*FAILED|error)' "$log" | head -n 40
    grep -A4 'panicked at' "$log" | head -n 60
    tail -n 20 "$log"
else
    echo "ok   the delegate: $(grep -Ec '^test .* \.\.\. ok' "$log") tests"
fi
finish "$result"
