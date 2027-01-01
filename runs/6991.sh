#!/usr/bin/env bash
# est_minutes=45 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6991 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
export_codex
git -C "$fixture/src" apply "$RUN_REPO/codex-tests/patches/0075-tests-bound-auth-setup.patch"
git -C "$fixture/src" apply "$RUN_REPO/codex-tests/patches/0076-tests-bound-auth-renewal.patch"

cd "$fixture/src/codex-rs"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false
export CARGO_PROFILE_CI_TEST_STRIP=debuginfo RUST_MIN_STACK=8388608 RAGON_UPSTREAM_TESTS=1
check() {
    local log=$RUN_EVIDENCE/$1.log name=$2
    shift 2
    cargo test --profile ci-test "$@" -j "${RAGON_RUN_CARGO_JOBS:-4}" \
        -- "$name" --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name"
}
check auth-renewal suite::auth_refresh::auth_renews_once_when_every_new_token_looks_expired \
    -p codex-login --test all
check later-manager suite::auth_refresh::a_manager_made_after_a_renewal_does_not_renew_again \
    -p codex-login --test all
check question-sent suite::auth_env::exec_asks_when_every_new_token_looks_expired \
    -p codex-exec --test all
check client-setup client::tests::client_setup_stops_when_credentials_keep_refreshing \
    -p codex-core --lib
finish_run
