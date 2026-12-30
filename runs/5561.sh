#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,openssl
# covers: a primary accepts its own name, id and network address at login --primary, signs in where it reaches itself and still refuses another primary; and (#5560, merged into #5561) the id of the configured primary is found without a search of the network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5561 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
export_codex || exit 1
# Without openssl the sign-in tests return early and still print "ok".
command -v openssl >/dev/null || { echo "openssl is missing: the tests would not run" >&2; exit 1; }
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/node.rs" "$fixture/src/codex-rs/ragon/src/node.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
tests=(
    a_primary_accepts_its_own_name_and_network_address
    login_primary_by_status_id_with_a_configured_host_does_not_browse
    a_new_address_of_the_same_primary_is_remembered
    a_replaced_primary_stops_every_client_until_the_user_agrees_and_a_renewed_one_does_not
)
cargo test --release -p ragon-launcher --lib -- --exact "${tests[@]/#/signin_area_tests::}" 2>&1 |
    tee "$RUN_EVIDENCE/tests.log"
for name in "${tests[@]}"; do
    grep -Fxq "test signin_area_tests::$name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
