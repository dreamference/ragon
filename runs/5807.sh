#!/bin/bash
# Run script: bug #5807, a running LAN listener presents a replaced node certificate
# (ragon-rs/web/src/tls.rs).
# est_minutes=5
# The tests serve TLS on a loopback port with a certificate authority of their own, in a temporary
# folder: no model, no network, no account.
#   bash runs/5807.sh      CARGO_TARGET_DIR and CARGO_BUILD_JOBS are cargo's own
set -u
cd "$(dirname "$0")/../ragon-rs/web" || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" = darwin ] && platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
result=PASS
log="$(cargo test --lib --test public_wiring -- leaf 2>&1)" || result=FAIL
printf '%s\n' "$log" | tail -n 40
# By name, so a test that is gone or renamed cannot pass unnoticed. The last is the public page's.
for name in tls::tests::lan_listener_uses_replaced_leaf_on_later_handshake \
    tls::tests::the_old_leaf_is_served_while_another_handshake_reads_the_new_files \
    tls::tests::a_pipe_or_a_link_in_place_of_the_leaf_keeps_the_old_leaf \
    tls::tests::files_past_the_size_limit_keep_the_old_leaf \
    tls::tests::a_replaced_leaf_without_the_advertised_names_is_not_taken \
    running_page_presents_the_renewed_leaf_without_restarting; do
    case "$log" in *"test $name ... ok"*) ;; *) echo "not green: $name"; result=FAIL ;; esac
done
echo "RUN-RESULT issue=5807 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
