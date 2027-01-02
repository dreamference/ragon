#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark scope=shared kit=none tools=git,cargo,python3.11,openssl
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7206 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
test "$(git rev-parse HEAD)" = "$RUN_HEAD"
printf 'head=%s\n' "$RUN_HEAD" | tee "$RUN_EVIDENCE/head.log"

if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy, tzlocal' 2>/dev/null; then
    prepare_run_python
fi
run_pytest 19 tests/test_certificate_same_key.py \
    tests/test_cluster_certificates.py::test_the_daily_run_sends_the_reissued_authority_to_a_member

git archive "$RUN_HEAD" \
    ragon-rs/airgapped ragon-rs/log ragon-rs/node-package ragon-rs/remote-node \
    ragon-rs/safegit ragon-rs/supervisor ragon-rs/telemetry-store ragon-rs/vectors | tar -xf - -C "$fixture"
manifest="$fixture/ragon-rs/remote-node/Cargo.toml"
tests=(
    pairing_wire::tests::checks_the_shared_authority_cases
    pairing_request::tests::native_pairing_reuses_the_saved_authority
)
for test in "${tests[@]}"; do
    log="$RUN_EVIDENCE/${test##*::}.log"
    printf 'head=%s\n' "$RUN_HEAD" | tee "$log"
    cargo test --manifest-path "$manifest" --lib -j "${CARGO_BUILD_JOBS:-4}" -- --exact "$test" 2>&1 | tee -a "$log"
    expect_cargo_pass "$log" "$test"
done
finish_run
