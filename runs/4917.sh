#!/usr/bin/env bash
# est_minutes=3
#
# Work package #4917, the part that needs no certificate:
#   #4170, #4203  the Mac node install takes for root only what the signed list that root verified names
#   #3944         the Mac engine is built away from the signing identity, and signed without being started
#   #901          the Windows signing step: present in the release, and skipped with a line without its secret
# The tests make their own release, keys and stand-in tools; no account, certificate or network is used.
set -u
result=FAIL
head=unknown
finish() {
    printf 'RUN-RESULT issue=4917 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
    [ "$result" = PASS ] || exit 1
}
trap finish EXIT
cd "$(dirname "$0")/.." || exit 1
head="$(git rev-parse HEAD)" || exit 1
python="${PYTHON:-python3}"
[ -n "${PYTHON:-}" ] || [ ! -x .venv/bin/python ] || python=.venv/bin/python
# pytest ends with 5 when a name matches no test, so a renamed test is a FAIL too.
"$python" -m pytest -q -p no:cacheprovider tests/test_install_mac_node.py \
    -k 'signed_sums or without_a_signature or changed_after_its_check' || exit 1
"$python" -m pytest -q -p no:cacheprovider tests/test_mac_engine_workflow.py tests/test_mac_engine_tarball.py \
    tests/test_workflow_supply_chain.py tests/test_macos_signing.py tests/test_windows_signing_workflow.py \
    tests/test_required_ci_jobs.py || exit 1
result=PASS
