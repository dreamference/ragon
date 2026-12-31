#!/usr/bin/env bash
# Tracker #6257: an address that takes no connection does not stop an approved one that does.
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
    printf 'RUN-RESULT issue=6257 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    exit "$rc"
}
trap finish EXIT
trap 'exit 1' TERM HUP INT

work=$(mktemp -d) || exit 1
# These crates stand alone, and the launcher's manifest above them does not load without Codex:
# build a copy without it, as CI moves it aside.
(cd "$repo" && tar -cf - --exclude=target ragon-rs) | tar -xf - -C "$work" || exit 1
rm -f "$work/ragon-rs/Cargo.toml"
manifest=$work/ragon-rs/telemetry-export/Cargo.toml
CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$work/target} cargo test --manifest-path "$manifest" \
    --test generation an_unreachable_first_address_does_not_stop_a_reachable_one 2>&1 | tee "$work/log" || exit 1
# A name that matches no test would pass as well.
grep -q '^test result: ok\. [1-9]' "$work/log" && result=PASS
