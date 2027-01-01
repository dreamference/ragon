#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,git
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || export RUN_REPO="$(cd "$(dirname "$0")/.." && pwd)"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=6615 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}"
source "$RUN_REPO/runs/common.bash" || exit 1
own_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    own_evidence=$(mktemp -d)
    export RUN_EVIDENCE="$own_evidence"
fi
cleanup_run() { [[ -z $own_evidence ]] || rm -rf -- "$own_evidence"; }
start_run 6615 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
run_pytest 11 \
    tests/test_forge_three_nodes.py::test_a_forge_that_0_9_12_moved_is_handed_over_by_the_commands_every_refusal_names \
    tests/test_forge_three_nodes.py::test_the_hand_over_restores_the_set_of_the_node_the_forge_was_moved_to \
    tests/test_forge_three_nodes.py::test_no_other_paired_machine_is_told_to_hand_its_forge_over \
    tests/test_forge_three_nodes.py::test_the_hand_over_uses_the_ssh_port_that_the_node_is_paired_on \
    tests/test_forge_three_nodes.py::test_the_node_the_forge_was_moved_to_says_where_another_ssh_port_is_named \
    tests/test_forge_three_nodes.py::test_the_hand_over_says_what_access_it_needs_and_that_forge_on_is_not_part_of_it \
    tests/test_forge_three_nodes.py::test_the_hand_over_stops_at_the_step_that_fails \
    tests/test_forge_three_nodes.py::test_a_node_that_answers_on_its_paired_ssh_port_alone_is_not_off \
    tests/test_forge_three_nodes.py::test_a_set_that_is_still_being_copied_is_not_restored
finish_run
