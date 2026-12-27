#!/usr/bin/env bash
# est_minutes=5
# Run in a staged Linux run-job checkout. Covers the synthetic overlay and
# Windows workflow contracts. Live Android and Windows require separate runs.
set -eu
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
result=FAIL
receipt() {
    echo "RUN-RESULT issue=1014 result=$result platform=linux-x86_64-fixture head=$head needs=none"
}
trap receipt EXIT
[[ $(uname -sm) == 'Linux x86_64' ]]
../../run-job python 0 tests/test_as_team.py tests/test_windows_node_proof_workflow.py \
    tests/test_phone_qa.py::test_scheduled_overlay_command_passes_end_to_end_with_full_synthetic_fixtures \
    tests/test_phone_qa.py::test_scheduled_overlay_command_requires_each_independent_evidence_pillar
result=PASS
