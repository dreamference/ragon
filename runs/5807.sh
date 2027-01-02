#!/bin/bash
# Run script: bug #5807, a running LAN listener presents a replaced node certificate
# (ragon-rs/web/src/tls.rs).
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# The tests serve TLS on a loopback port with a certificate authority of their own, in a temporary
# folder: no model, no network, no account.
#   bash runs/5807.sh      CARGO_TARGET_DIR and CARGO_BUILD_JOBS are cargo's own
set -u

export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-5807}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-5807-$RUN_HEAD}"
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5807 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs || exit 1
# The launcher manifest belongs to the patched Codex workspace.
rm -- "$fixture/source/ragon-rs/Cargo.toml" || exit 1
cd "$fixture/source/ragon-rs/web" || exit 1
result=PASS
log="$RUN_EVIDENCE/cargo.log"
cargo test --lib --test public_wiring -- leaf > "$log" 2>&1 || result=FAIL
tail -n 40 "$log"
# By name, so a test that is gone or renamed cannot pass unnoticed. The last is the public page's.
for name in tls::tests::lan_listener_uses_replaced_leaf_on_later_handshake \
    tls::tests::the_old_leaf_is_served_while_another_handshake_reads_the_new_files \
    tls::tests::a_pipe_or_a_link_in_place_of_the_leaf_keeps_the_old_leaf \
    tls::tests::files_past_the_size_limit_keep_the_old_leaf \
    tls::tests::a_replaced_leaf_without_the_advertised_names_is_not_taken \
    running_page_presents_the_renewed_leaf_without_restarting; do
    grep -Fxq "test $name ... ok" "$log" || { echo "not green: $name"; result=FAIL; }
done
[ "$result" = PASS ] || exit 1
finish_run
