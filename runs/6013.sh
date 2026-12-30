#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# A session over the VPN holds the node to its pin and leaves other HTTPS servers to the computer's authorities.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6013 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/proxy.rs" "$fixture/src/codex-rs/ragon/src/proxy.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    route_aware_pool_preserves_system_trust_for_non_overlay_host
    codexs_pool_follows_no_redirect_from_the_bound_node
    codexs_own_client_reaches_the_overlay_name_under_the_pin_alone
)
cargo test --release -p ragon-launcher --test primary_proof --test overlay_session -- --exact "${tests[@]}" 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
