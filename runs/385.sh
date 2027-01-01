#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# Proves the shipped default of [features] node_pairing_v2: on until the user writes otherwise, and off for a file
# that cannot be read or parsed, in Ragon's own reader and through install.sh. Then a Mac's "Add to my cluster",
# fresh and resumed, with the switch off. The Windows installer's half runs too where pwsh is on PATH.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 385 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
run_pytest 148 tests/test_node_pairing_switch.py \
    tests/test_install_mac_node.py::test_a_mac_with_pairing_off_joins_nothing_until_it_is_on \
    tests/test_install_mac_node.py::test_the_offer_follows_the_switch_as_ragon_reads_it || exit 1
if shell=$(command -v pwsh); then
    for group in -SshConsentOnly -KindOnly; do
        POWERSHELL_TELEMETRY_OPTOUT=1 "$shell" -NoProfile -File tests/windows/install-node.tests.ps1 "$group" 2>&1 |
            tee "$RUN_EVIDENCE/windows$group.log"
    done
fi
finish_run
