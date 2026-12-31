#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# covers: the primary's own join of its overlay against a stand-in NetBird: connected (or connecting) to another network, or giving no status, it is refused with that connection left alone and `netbird down` never run; from no connection or one to its own management it joins as before.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6683 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/remote_join.rs" "$fixture/src/codex-rs/ragon/src/remote_join.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    remote_join::tests::the_primarys_join_does_not_end_a_connection_to_another_network
    remote_join::tests::the_primarys_join_replaces_its_own_or_no_connection
    remote_join::tests::a_client_connected_to_another_network_is_not_enrolled
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]}" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
