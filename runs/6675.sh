#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none
# Run script for #6675: a repository turn keeps its bounds after the last page following it closes.
# A stand-in app-server and forge: no model, no network.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6675 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts dreamference
# The web crate can run without the launcher or the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
test_name=chat_repos::tests::a_turn_keeps_its_bounds_when_the_last_page_following_it_closes
cd "$fixture/source"
cargo test --manifest-path ragon-rs/web/Cargo.toml -j "${CARGO_BUILD_JOBS:-4}" --lib "$test_name" -- --exact 2>&1 |
    tee "$RUN_EVIDENCE/web.log"
expect_cargo_pass "$RUN_EVIDENCE/web.log" "$test_name" || exit 1
finish_run
