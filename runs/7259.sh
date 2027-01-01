#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7259 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"
log="$RUN_EVIDENCE/signal-libs.log"
cargo test --release -p ragon-supervisor -p ragon-signal -p ragon-log --lib 2>&1 | tee "$log"
for test_name in \
    serve::tests::the_trace_fixture_closes_the_websocket_after_the_third_turn \
    serve::tests::an_accepted_message_is_one_trace_named_beside_the_turn_and_nothing_with_telemetry_off \
    cli::tests::lifecycle_operations_share_a_lock_until_the_holder_releases_it \
    cli::tests::a_bridge_that_is_not_here_is_refused_before_any_sudo \
    cli::tests::with_several_bridges_the_commands_need_a_name; do
    grep -Fxq "test $test_name ... ok" "$log"
done
finish_run
