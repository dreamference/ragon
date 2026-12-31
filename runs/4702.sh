#!/usr/bin/env bash
# est_minutes=40 needs=none platform=mac scope=platform-specific kit=none tools=cargo,openssl,python3.11
# covers: The launcher's and the supervisor's tests, as launcher-macos.yml runs them, pass on a Mac whose openssl closes a connection without TLS's own end.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4702 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
grep -Fq 'cargo test --release -p ragon-launcher -p ragon-supervisor' "$RUN_REPO/.github/workflows/launcher-macos.yml"
prepare_run_python
openssl version | tee "$RUN_EVIDENCE/openssl.log"
export_codex || exit 1
for file in mac_node_update signin_area_tests; do
    cmp "$RUN_REPO/ragon-rs/src/$file.rs" "$fixture/src/codex-rs/ragon/src/$file.rs"
done
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
# A short path, for the tests' sockets; its name holds "older", as a Mac's own temporary folder does.
short=$(mktemp -d /tmp/folder.XXXXXX)
trap 'code=$?; rm -rf "$short"; end_run "$code"' EXIT
export TMPDIR="$short"
cargo test --release --no-fail-fast -p ragon-launcher -p ragon-supervisor 2>&1 | tee "$RUN_EVIDENCE/tests.log"
for name in \
    mac_node_update::tests::an_update_of_a_node_without_an_install_record_begins_one \
    signin_area_tests::the_start_trusts_the_pinned_ca_before_the_readiness_wait \
    signin_area_tests::exec_server_remote_reaches_a_paired_primary_over_the_vpn_after_the_proof \
    signin_area_tests::exec_server_remote_waits_for_a_primary_that_is_away_and_goes_on_when_it_is_back
do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/tests.log"
done
finish_run
