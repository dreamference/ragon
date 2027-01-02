#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7209 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
export_codex
cd "$fixture/src/codex-rs"

tests=(
    auth::pin::name_tests::a_reissued_authority_with_the_same_key_is_no_change
    auth::pin::name_tests::renewal_refuses_a_different_name_or_wider_limits
    auth::pin::name_tests::an_exported_copy_warns_one_year_before_its_own_end
    auth::prove::tests::a_saved_sign_in_connects_twice_before_its_authority_ends
    auth::prove::tests::a_saved_sign_in_connects_twice_after_its_authority_ends
    auth::prove::tests::a_new_key_after_expiry_explains_how_to_confirm_replacement
    auth::pin::name_tests::a_join_file_refreshes_only_the_same_machine_authority
    auth::pin::name_tests::store_refresh_remembers_refusal_and_reads_back_a_later_success
    auth::pin::name_tests::store_refresh_does_not_ask_without_an_interactive_session
    auth::pin::name_tests::slow_store_refresh_releases_the_start_and_shares_an_in_flight_prompt
    auth::prove::tests::first_vpn_contact_keeps_the_saved_sign_in
    auth::prove::tests::vpn_refuses_a_different_authority_with_a_way_to_confirm_it
    auth::prove::tests::an_ended_machine_pin_only_vouches_for_its_successor_at_the_door
    auth::prove::tests::meet_rechecks_the_exact_renewal_before_updating_the_pin
    auth::prove::tests::door_pinned_rechecks_the_exact_renewal_before_accepting_it
)
case "$RUN_PLATFORM" in
    linux|spark) tests+=(auth::prove::tests::renewal_finishes_a_user_copy_after_a_stop) ;;
esac
for test in "${tests[@]}"; do
    log="$RUN_EVIDENCE/${test##*::}.log"
    printf 'head=%s\n' "$RUN_HEAD" | tee "$log"
    cargo test --release -p ragon-launcher --lib -j "${CARGO_BUILD_JOBS:-4}" -- --exact "$test" 2>&1 | tee -a "$log"
    expect_cargo_pass "$log" "$test"
done
finish_run
