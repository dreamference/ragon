#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: a client's `ragon node remote join` against a stand-in NetBird: connected to another network it is refused with that connection left alone, connected to the node before it reconnects, and it counts as enrolled only once NetBird names the node's management.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6144 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/remote_join.rs" "$fixture/src/codex-rs/ragon/src/remote_join.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    remote_join::tests::a_client_connected_to_another_network_is_not_enrolled
    remote_join::tests::a_client_joins_whether_or_not_it_was_connected_to_this_node_before
    remote_join::tests::a_client_that_netbird_up_leaves_unconnected_is_not_enrolled
    remote_join::tests::the_service_is_installed_and_started_only_as_far_as_it_is_missing
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
