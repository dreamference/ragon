#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=git,cargo
# The packet checks must reach the size limit with slow Git. The pair checks both notice settings.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6794 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
cargo test --release -p ragon-advise --test chain --test hooks --no-run \
    > "$RUN_EVIDENCE/build.log" 2>&1 || { tail -n 30 "$RUN_EVIDENCE/build.log"; exit 1; }

pair=a_pair_stays_silent_as_before
cargo test --release -p ragon-advise --test chain "$pair" -- --exact \
    2>&1 | tee "$RUN_EVIDENCE/chain.log"
expect_cargo_pass "$RUN_EVIDENCE/chain.log" "$pair"

mkdir "$fixture/slow-git"
export RUN_REAL_GIT=$(command -v git)
printf '%s\n' '#!/bin/sh' 'sleep 0.4' 'exec "$RUN_REAL_GIT" "$@"' > "$fixture/slow-git/git"
chmod +x "$fixture/slow-git/git"
cases=(
    packet_over_budget_with_verbatim_user_text_skips_the_consult
    advisor_time_limit_stuck_packet_over_budget_shows_the_size_reason
    advisor_time_limit_verdict_packet_over_budget_shows_the_size_reason
    verdict_packet_over_budget_does_not_retry_the_same_diff
)
log="$RUN_EVIDENCE/hooks.log"
PATH="$fixture/slow-git:$PATH" cargo test --release -p ragon-advise --test hooks -- --exact "${cases[@]}" \
    2>&1 | tee "$log"
for test_name in "${cases[@]}"; do
    grep -Fxq "test $test_name ... ok" "$log"
done
grep -Eq '^test result: ok\. 4 passed; 0 failed; 0 ignored;' "$log"
finish_run
