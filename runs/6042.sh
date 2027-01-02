#!/usr/bin/env bash
# Tracker #6042: attempts that could not be written down are not spent.
# Loopback and temporary folders only; no model, GPU or running service.
# est_minutes=15 needs=none platform=linux,spark,mac
set -uo pipefail

result=FAIL
work=
repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
case $(uname -s) in Darwin) platform=mac ;; *) platform=linux ;; esac
platform=${RUN_PLATFORM:-$platform}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || cat "$repo/.ragon-commit" 2>/dev/null || echo unknown)}

finish() {
    local rc=1
    trap - EXIT
    [[ -n $work ]] && rm -rf -- "$work"
    [[ $result == PASS ]] && rc=0
    printf 'RUN-RESULT issue=6042 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    exit "$rc"
}
trap finish EXIT
trap 'exit 1' TERM HUP INT

work=$(mktemp -d) || exit 1
# These crates stand alone, and the launcher's manifest above them does not load without Codex:
# build a copy without it, as CI moves it aside.
(cd "$repo" && tar -cf - --exclude=target ragon-rs) | tar -xf - -C "$work" || exit 1
rm -f "$work/ragon-rs/Cargo.toml"
manifest=$work/ragon-rs/watchdog/Cargo.toml
tests=(
    alert_tests::attempts_that_could_not_be_recorded_are_not_spent
    alert_tests::a_refused_key_stays_refused_when_the_answer_cannot_be_written
    alert_tests::a_wait_the_server_asked_for_stays_when_the_answer_cannot_be_written
    alert_tests::a_second_sender_neither_sends_nor_overwrites_the_record
    alert_tests::a_sender_that_ends_frees_the_record_while_a_child_still_has_its_lock_open
)
for test in "${tests[@]}"; do
    CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$work/target} cargo test --manifest-path "$manifest" \
        --lib "$test" -- --exact 2>&1 | tee "$work/log" || exit 1
    grep -Fxq "test $test ... ok" "$work/log" || exit 1
    grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored' "$work/log" || exit 1
done
result=PASS
