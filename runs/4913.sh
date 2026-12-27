#!/usr/bin/env bash
# est_minutes=12
#
# Work package #4913: what a Mac or Windows node needs of its computer.
#   #4442  one report and one question on both systems; without a yes nothing is changed
#   #4441  the Windows network Private with its firewall rule, also for a cable network of later
#   #4443  the uninstall puts back what is still as the set-up left it, and nothing else
#   #4440  the graphics memory and the page file for the Advisor on Windows
# The tests bring their own readings, records and stand-in system tools; no setting of this computer is
# read or changed. PowerShell (pwsh, or RAGON_TEST_PWSH) and cargo are needed.
set -u
result=FAIL
head=unknown
tmp=
finish() {
    [ -z "$tmp" ] || rm -rf "$tmp"
    printf 'RUN-RESULT issue=4913 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
    [ "$result" = PASS ] || exit 1
}
trap finish EXIT
cd "$(dirname "$0")/.." || exit 1
head="$(git rev-parse HEAD)" || exit 1
tmp="$(mktemp -d)" || exit 1
python="${PYTHON:-python3}"
[ -n "${PYTHON:-}" ] || [ ! -x .venv/bin/python ] || python=.venv/bin/python

# pytest ends with 5 when a name matches no test, so a renamed test is a FAIL too. A test that is skipped
# because PowerShell is missing proves nothing.
tests() {
    "$python" -m pytest -q -rs -p no:cacheprovider --basetemp="$tmp/pytest" "$@" 2>&1 | tee "$tmp/pytest.log"
    [ "${PIPESTATUS[0]}" -eq 0 ] || exit 1
    ! grep -q '^SKIPPED.*pwsh' "$tmp/pytest.log" || exit 1
}
tests tests/test_host_setup_windows_ps1.py tests/test_host_setup_transaction.py tests/test_windows_node_memory.py
tests tests/test_install_mac_node.py -k 'changes_settings_only_with_a_yes or mac_set_up_ended'
tests tests/test_install_node_ps1.py -k 'host_setup or offers_the_old_memory or way_back_is_the_last_step or puts_the_memory_back'

# The launcher's manifest inherits from the Codex workspace; without it the supervisor is a crate of its own.
mkdir "$tmp/tree" || exit 1
git archive HEAD ragon-rs >"$tmp/tree.tar" || exit 1
tar -xf "$tmp/tree.tar" -C "$tmp/tree" || exit 1
rm "$tmp/tree/ragon-rs/Cargo.toml" || exit 1
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$tmp/target}"
crate="$tmp/tree/ragon-rs/supervisor/Cargo.toml"
cargo test --manifest-path "$crate" --lib -- memory_setup macos_power 2>&1 | tee "$tmp/lib.log"
[ "${PIPESTATUS[0]}" -eq 0 ] || exit 1
# cargo is content with a name that matches no test.
for name in memory_setup::tests::the_way_back macos_power::tests::a_setting_changed_since; do
    grep -q "^test $name.* ok$" "$tmp/lib.log" || exit 1
done
cargo test --manifest-path "$crate" --test host_setup --test host_setup_mac --test host_setup_windows \
    --test memory_setup --test network_setup || exit 1
result=PASS
