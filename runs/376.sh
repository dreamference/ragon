#!/usr/bin/env bash
# est_minutes=10 needs=none platform=mac scope=platform-specific kit=none tools=python3.11
# covers: Mac half of #376. On a real Mac an undo with nothing to undo says so, an undo with a receipt (in a temporary
# folder) is refused over SSH, and the real Remote Login state is the same before and after. The installer's consent
# tests run against a disposable Mac with stand-ins for sudo, launchctl and systemsetup.
# Not shown: a real decline, accept or undo; those need a person at the Mac with administrator rights.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 376 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $RUN_PLATFORM == mac && $(uname -s) == Darwin ]] || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"

login() { # the line of the SSH service; fails when the state cannot be read
    launchctl print-disabled system > "$fixture/services" || return 1
    grep -F '"com.openssh.sshd"' "$fixture/services"
}
before=$(login) || { echo 'The Remote Login state could not be read' >&2; exit 1; }
prefix=$fixture/prefix
mkdir "$prefix"
undo() { RAGON_MAC_PREFIX="$prefix" bash install.sh --role node --undo-remote-login < /dev/null 2>&1; }

said=$(undo) || { printf '%s\n' "$said"; exit 1; }
[[ $said == *'no Remote Login (SSH) change to undo'* ]] || { printf '%s\n' "$said"; exit 1; }
mkdir "$prefix/remote-login-enabled"
if said=$(export SSH_CONNECTION='run script'; undo); then
    printf 'The undo over SSH was not refused\n%s\n' "$said" >&2
    exit 1
fi
[[ $said == *'Undo Remote Login locally on the Mac'* ]] || { printf '%s\n' "$said"; exit 1; }
[[ -d $prefix/remote-login-enabled ]] || exit 1
after=$(login) || exit 1
[[ $after == "$before" ]] || { echo 'The Remote Login state changed' >&2; exit 1; }

tests=(
    mac_remote_login_consent_and_undo
    mac_remote_login_preserves_state
    a_remote_login_change_cut_short_can_still_be_undone
    a_refused_remote_login_change_leaves_the_finished_install_a_success
    undo_is_refused_where_it_could_cut_the_session_it_runs_in
    undo_without_administrator_permission_changes_nothing
    the_offer_follows_the_switch_as_ragon_reads_it
    a_yes_to_remote_login_changes_nothing_once_pairing_is_off
    a_mac_without_remote_login_goes_on_with_the_join_once_it_is_on
)
run_pytest 38 "${tests[@]/#/tests/test_install_mac_node.py::test_}"
grep -Fq 'undo_is_refused_where_it_could_cut_the_session_it_runs_in[SUDO_USER]' "$RUN_EVIDENCE/pytest.xml"
finish_run
