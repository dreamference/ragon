#!/usr/bin/env bash
# est_minutes=60 needs=none platform=linux scope=shared kit=none tools=cargo,python3,ragon-admin
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5585 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$RUN_REPO/codex-tests/proof.bash"

# Inherit both overrides on purpose: the runner must clear them, and Cargo must not add one back.
touch "$fixture/inherited-ca.pem"
export CODEX_CA_CERTIFICATE="$fixture/inherited-ca.pem" SSL_CERT_FILE="$fixture/inherited-ca.pem"

run_codex_proof <<'GROUPS'
inherited-ca	6	(binary_id(codex-http-client) & test(=route_aware_client_pool::tests::request_failures_classify_real_untrusted_certificate_handshakes)) | (binary_id(codex-http-client) & test(=route_aware_client_pool::tls_fallback_tests::does_not_retry_a_non_replayable_streaming_request)) | (binary_id(codex-http-client) & test(=route_aware_client_pool::tls_fallback_tests::retries_a_native_tls_failure_after_another_request_caches_rustls)) | (binary_id(codex-http-client) & test(=route_aware_client_pool::tls_fallback_tests::retries_a_native_tls_protocol_failure_once_with_rustls)) | (binary_id(codex-http-client) & test(=route_aware_client_pool::tls_fallback_tests::retries_a_tls_protocol_failure_when_request_url_contains_certificate_markers)) | (binary_id(codex-http-client) & test(=route_aware_client_pool::tls_fallback_tests::successful_rustls_fallback_replays_the_request_and_reuses_the_destination))
GROUPS
finish_run
