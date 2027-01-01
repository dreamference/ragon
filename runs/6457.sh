#!/usr/bin/env bash
# Tracker #6457: a secondary that `node migrate` registered gets its service key with the admin's approval.
# A real accounts service and the pairing of both sides on loopback; no GPU, model or second machine.
# The node without Python (macOS, Windows) is its Rust command, built here, against the same primary.
# est_minutes=12 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,bwrap,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6457 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
file=tests/test_pairing_requests.py
run_pytest 27 "$file::test_an_approved_pairing_gives_a_migrated_secondary_its_service_key" \
    "$file::test_only_an_approved_pairing_gives_a_reserved_account_its_key" \
    "$file::test_a_service_key_is_kept_when_the_last_step_here_fails" \
    "$file::test_a_migrated_secondary_paired_the_old_way_gets_its_key_once_its_old_pairing_is_removed" \
    "$file::test_a_revoked_service_key_is_not_replaced_by_a_later_approval" \
    "$file::test_a_primary_chosen_during_the_completion_never_gets_the_former_ones_service_key" \
    "$file::test_a_completion_whose_ssh_key_is_gone_for_good_leaves_no_service_key" \
    "$file::test_a_service_key_is_used_only_once_the_pairing_is_confirmed" \
    "$file::test_a_first_service_key_is_looked_up_and_made_in_one_step" \
    "$file::test_a_service_key_that_could_not_be_written_is_installed_by_the_next_run" \
    "$file::test_a_service_key_that_could_not_be_staged_is_still_installed" \
    "$file::test_a_service_key_from_a_lost_completion_reply_is_recovered" \
    "$file::test_a_node_that_registers_gets_no_key_beside_an_earlier_one" \
    tests/test_e2e_node_request.py::test_a_migrated_secondary_gets_its_service_key_with_the_admins_approval \
    tests/test_e2e_node_request.py::test_a_service_key_that_could_not_be_written_comes_with_the_next_run \
    tests/test_secondary_pairing.py::test_an_expired_request_for_a_service_key_is_no_success_without_the_key \
    tests/test_secondary_pairing.py::test_an_expired_request_for_a_service_key_leaves_the_node_with_its_primary \
    tests/test_accounts_limiter.py::test_a_node_whose_account_was_reserved_is_told_what_its_admin_has_to_do
cp "$RUN_EVIDENCE/pytest.log" "$RUN_EVIDENCE/pytest-python-node.log"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0
rm -f ragon-rs/Cargo.toml # its workspace is the launcher's
crate=(--release -j "${CARGO_BUILD_JOBS:-4}" --manifest-path ragon-rs/remote-node/Cargo.toml)
for name in the_approval_brings_this_nodes_service_key \
    a_service_key_that_could_not_be_written_is_installed_by_the_next_run \
    a_service_key_is_used_only_once_this_node_follows_its_primary \
    a_node_that_follows_a_primary_may_ask_only_that_one_for_its_service_key \
    an_expired_request_for_a_service_key_leaves_the_node_with_its_primary; do
    cargo test "${crate[@]}" --lib "pairing_request::tests::$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "pairing_request::tests::$name"
done
cargo build "${crate[@]}" --example pairing_request 2>&1 | tee "$RUN_EVIDENCE/example.log"
file=tests/test_secondary_pairing_native.py
RAGON_PAIRING_NODE="$CARGO_TARGET_DIR/release/examples/pairing_request" \
    run_pytest 3 "$file::test_a_node_whose_account_was_reserved_gets_its_service_key" \
    "$file::test_a_service_key_that_could_not_be_written_comes_with_the_next_run" \
    "$file::test_a_service_key_from_a_lost_completion_reply_is_recovered"
finish_run
