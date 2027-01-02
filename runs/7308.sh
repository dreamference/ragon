#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,tar
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 7308 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source --exclude=ragon-rs/Cargo.toml ragon-rs
cd "$fixture/source/ragon-rs/web"
for name in app_server::tests::a_child_exit_is_confirmed_by_its_handle \
    chat_repos::tests::a_confirmed_app_server_exit_ends_an_orphaned_watch; do
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --lib -- --exact "$name" 2>&1 |
        tee "$RUN_EVIDENCE/${name##*::}.log"
    expect_cargo_pass "$RUN_EVIDENCE/${name##*::}.log" "$name"
done
finish_run
