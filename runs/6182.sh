#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,openssl
# covers: a terminal account command renews an expired access token once and asks again, says that the session ended when it cannot, and renews nothing for a key of its own.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6182 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    a_slash_command_renews_an_expired_sign_in_and_asks_again
    a_slash_command_says_that_the_session_ended_when_it_cannot_be_renewed
    a_slash_command_with_a_key_of_its_own_renews_nothing
)
cargo test --release -p ragon-launcher --test auth_refresh -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
