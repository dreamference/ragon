#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=codex-export
# #6794: five advisor tests that are not about the wait must hold where starting git is slow, as on Windows.
# They run here with a git that waits before it works; the pair test sets what Windows sets itself. RUN_CODEX_RS is the patched Codex workspace (codex-rs)
# that holds these crates; without it, the workspace two folders above the advise crate is used.
set -u

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
platform=${RUN_PLATFORM:-linux}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture"; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6794 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

workspace=${RUN_CODEX_RS:-$repo/codex/codex-rs}
[ -f "$workspace/Cargo.toml" ] || { echo "No Codex workspace at $workspace"; exit 1; }
fixture=$(mktemp -d)
git=$(command -v git) || exit 1
printf '#!/bin/sh\nsleep 0.4\nexec "%s" "$@"\n' "$git" > "$fixture/git"
chmod +x "$fixture/git"

cd "$workspace" || exit 1
cargo test --release -p ragon-advise --test chain --test hooks --no-run > "$fixture/build.log" 2>&1 ||
    { tail -n 30 "$fixture/build.log"; exit 1; }
status=0
run() {
    test=$1; shift
    if ! PATH="$fixture:$PATH" cargo test --release -p ragon-advise --test "$test" -- --exact "$@" > "$fixture/$test.log" 2>&1; then
        status=1
    fi
    grep -E '^test |^test result|panicked|left:|right:' "$fixture/$test.log" | head -n 30
}
run chain a_pair_stays_silent_as_before
grep -q '^test result: ok\. 1 passed' "$fixture/chain.log" || status=1
run hooks packet_over_budget_with_verbatim_user_text_skips_the_consult \
    advisor_time_limit_stuck_packet_over_budget_shows_the_size_reason \
    advisor_time_limit_verdict_packet_over_budget_shows_the_size_reason \
    verdict_packet_over_budget_does_not_retry_the_same_diff
grep -q '^test result: ok\. 4 passed' "$fixture/hooks.log" || status=1
exit "$status"
