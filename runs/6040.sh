#!/usr/bin/env bash
# Tracker #6040: a paired or waiting machine is not taken for the primary by the watchdog.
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
    printf 'RUN-RESULT issue=6040 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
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
    program::tests::an_unpaired_or_node_added_machine_is_not_the_primary
    program::tests::the_installed_service_is_asked_wherever_its_state_is
    program::tests::a_service_that_never_started_leaves_the_primary_supervised
    program::tests::a_service_that_never_started_but_holds_a_pin_is_not_the_primary
    program::tests::a_pin_that_cannot_be_looked_at_leaves_the_role_unknown
)
for test in "${tests[@]}"; do
    CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$work/target} cargo test --manifest-path "$manifest" \
        --lib "$test" -- --exact 2>&1 | tee "$work/log" || exit 1
    grep -Fxq "test $test ... ok" "$work/log" || exit 1
    grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored' "$work/log" || exit 1
done
result=PASS
