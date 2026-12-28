#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark,mac scope=shared kit=none
# covers: a node's web server takes other machines over HTTPS only, keeps plain HTTP on direct loopback, opens no LAN listener without a usable certificate, and an already paired sync device reaches the hub over TLS checked against the node's CA.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 463 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts dreamference
# These crates build outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
# A compiler cache would keep a server in the fixture's temporary folder after this run.
export RUSTC_WRAPPER=
cd "$fixture/source/ragon-rs"

# One named test per call, so that a renamed or skipped test cannot pass unnoticed.
run_test() {
    local log="$RUN_EVIDENCE/$3.log"
    cargo test --manifest-path "$1/Cargo.toml" "${@:4}" -- --exact "$2" 2>&1 | tee "$log" || return 1
    expect_cargo_pass "$log" "$2"
}

run_test web cli::tests::an_advertised_node_never_binds_without_lan_tls bind --lib || exit 1
run_test web cli::tests::lan_https_is_the_existing_node_default_for_sign_in_and_password_changes signin --lib || exit 1
run_test web cli::tests::a_failed_certificate_renewal_opens_no_lan_listener_although_the_old_leaf_loads renewal --lib || exit 1
run_test sync existing_device_reaches_the_real_hub_over_paired_tls_only sync --test cli_commands || exit 1
finish_run
