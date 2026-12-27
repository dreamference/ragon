#!/bin/bash
# Run script for tracker #4896: company sign-in, invites and account pages
# (#3828, #3829, #2177, #1169, #3924, #1058, #2602).
# est_minutes=12
# Every fixture is made per run: an accounts database, an in-process company provider, a stand-in accounts
# service. No node, no model, no network but the crates and packages a first build fetches.
#   bash runs/4896.sh                     all three parts and the RUN-RESULT line
#   bash runs/4896.sh python|desktop|web  one part, on a machine that has only its tools
# RAGON_TEST_PYTHON names the Python that has pytest. The desktop part needs `npm ci` in desktop/ui, the web
# part a Rust toolchain (CARGO_TARGET_DIR is kept when set).
set -u
cd "$(dirname "$0")/.." || exit 1
python="${RAGON_TEST_PYTHON:-python3}"
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" = darwin ] && platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"

# The tests by name: pytest fails when one is gone. A skipped test is no result.
python_part() {
    local said
    said="$("$python" -m pytest -q -rs -p no:cacheprovider \
        tests/test_account_invites.py::test_the_invite_puts_the_new_account_into_its_group \
        tests/test_account_invites.py::test_an_invite_whose_group_is_gone_gives_no_group_and_tells_the_admin \
        tests/test_account_invites.py::test_a_reset_with_no_chat_sender_gives_the_admin_the_link_to_hand_over \
        tests/test_admin_accounts.py::test_an_invited_person_is_in_the_invites_group_in_admin \
        tests/test_admin_accounts.py::test_a_chat_reset_that_cannot_be_sent_shows_the_admin_the_link \
        tests/test_accounts_service_start.py::test_a_secondary_whose_primary_is_not_advertised_waits_with_growing_pauses \
        tests/test_accounts_enterprise.py::test_a_provider_that_breaks_off_frees_its_turn_for_the_next_callback \
        tests/test_accounts_enterprise_links.py::test_an_unlink_while_the_provider_answers_opens_no_session \
        tests/test_account_invite_page.py::test_the_password_and_name_rules_are_those_of_an_account \
        tests/test_accounts_bindings.py::test_creation_base_same_second_role_loss_revocation_fails_closed \
        2>&1)" || { printf '%s\n' "$said" | tail -n 40; return 1; }
    printf '%s\n' "$said" | tail -n 5
    case "$said" in *" skipped"*) return 1 ;; esac
}

desktop_part() {
    (cd desktop/ui && npx --no-install vitest run src/appWebRefused.test.tsx src/admin/accessInvite.test.ts \
        src/admin/accessSignin.test.ts src/admin/pages/accounts/AccountsRunner.test.tsx 2>&1 | tail -n 40
        exit "${PIPESTATUS[0]}")
}

# The web crate builds by itself in a copy of the committed tree without the launcher's workspace file.
web_part() {
    local said copy ok=0
    copy="$(mktemp -d)"
    git archive HEAD | tar -x -C "$copy" && rm "$copy/ragon-rs/Cargo.toml" || { rm -rf "$copy"; return 1; }
    said="$(cargo test --release --manifest-path "$copy/ragon-rs/web/Cargo.toml" \
        --target-dir "${CARGO_TARGET_DIR:-$copy/target}" --test admin --test enterprise -- --exact \
        accounts_routes_resolve_primary_bind_selected_node_and_fail_closed \
        a_callback_beyond_the_queue_says_so_and_can_be_sent_again \
        a_callback_that_waits_its_turn_behind_others_still_signs_in 2>&1)" || ok=1
    rm -rf "$copy"
    printf '%s\n' "$said" | tail -n 40
    [ "$ok" = 0 ] && [ "$(printf '%s\n' "$said" | grep -c '^test .* \.\.\. ok$')" = 3 ]
}

case "${1:-all}" in
    python | desktop | web) "$1_part"; exit ;;
    all) ;;
    *) echo "usage: runs/4896.sh [python|desktop|web]" >&2; exit 2 ;;
esac
result=PASS
for part in python desktop web; do
    "${part}_part" || { echo "failed: $part"; result=FAIL; }
done
echo "RUN-RESULT issue=4896 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
