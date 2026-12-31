#!/usr/bin/env bash
# Tracker #6046: a running update is seen although one read of the lock list misses it.
# Loopback and temporary folders only; no model, GPU or running service.
# est_minutes=15 needs=none platform=linux,spark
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
    printf 'RUN-RESULT issue=6046 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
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
    linux::tests::a_lock_on_another_device_is_not_the_updates_and_a_missed_read_is_repeated
    linux::tests::a_look_does_not_disturb_the_update_and_sees_its_lock
)
for test in "${tests[@]}"; do
    CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$work/target} cargo test --manifest-path "$manifest" \
        --lib "$test" -- --exact 2>&1 | tee "$work/log" || exit 1
    grep -q '^test result: ok\. 1 passed;' "$work/log" || exit 1
done
result=PASS
