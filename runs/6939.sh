#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux scope=shared kit=none tools=git,cargo,python3.11,bwrap,ip
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6939 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ $(id -u) == 0 ]]; then
    printf '%s\n' 'Run as an ordinary user to exercise the permission regressions.' >&2
    exit 1
fi
select_run_python
export_codex
cd "$fixture/src/codex-rs"
for name in pair_matrix_gives_the_supervised_bridge_its_primary \
    pair_matrix_leaves_an_unconfigured_supervised_bridge_alone \
    pair_matrix_on_a_closed_bridge_folder_fails_only_when_the_bridge_is_set_up \
    pair_matrix_beside_a_folder_it_may_not_read_asks_the_supervisor \
    pair_matrix_prints_no_code_the_supervised_bridge_cannot_redeem \
    pair_matrix_failed_supervised_write_keeps_the_local_pairing; do
    log="$RUN_EVIDENCE/$name.log"
    cargo test --profile ci-test -j6 -p ragon-launcher --test auth_commands "$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "$name"
done
for name in a_primary_is_never_read_with_the_authority_of_another_pairing \
    a_pairing_cut_short_leaves_the_former_primary_whole \
    a_failed_pairing_leaves_an_earlier_releases_setup_its_authority \
    a_bridge_reading_during_a_pairing_sees_one_setup_whole \
    a_pairing_that_fails_at_its_last_step_keeps_the_bindings \
    a_staged_pairing_that_cannot_publish_its_primary_restores_the_bindings \
    a_primary_without_an_authority_does_not_take_a_former_one \
    interrupted_primary_replacement_recovers_only_the_active_primarys_bindings; do
    log="$RUN_EVIDENCE/$name.log"
    cargo test --profile ci-test -j6 -p ragon-chat --lib "bindings::tests::$name" -- --exact 2>&1 | tee "$log"
    expect_cargo_pass "$log" "bindings::tests::$name"
done
cargo build --profile ci-test -j6 -p codex-cli --bin codex
mkdir "$fixture/bin"
cp --reflink=auto "${CARGO_TARGET_DIR:-$PWD/target}/ci-test/codex" "$fixture/bin/ragon"
printf '127.0.0.1 localhost\n' > "$fixture/hosts"
cd "$fixture/source"
log="$RUN_EVIDENCE/supervised-matrix.log"
RAGON_MESSENGER_BIN="$fixture/bin/ragon" RAGON_RELEASE_GATE=1 \
    bwrap --unshare-user --unshare-net --cap-add CAP_NET_ADMIN --dev-bind / / \
    --ro-bind "$fixture/hosts" /etc/hosts \
    sh -c 'ip address add 100.64.0.1/32 dev lo && exec "$@"' sh \
    "$RUN_PYTHON" -m pytest -v -p no:cacheprovider tests/test_messenger_matrix_supervised.py 2>&1 | tee "$log"
grep -Eq '^=+ 2 passed in .* =+$' "$log"
finish_run
