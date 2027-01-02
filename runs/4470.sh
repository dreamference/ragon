#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux,spark scope=shared kit=none
# Tests ask no docker of the machine they run on (issue 4470).
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4470 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO" || exit 1
export PYTHONDONTWRITEBYTECODE=1
# The receipt is for the Linux fixture. Native node examples are tested separately.
unset RAGON_CLUSTER_NODE
if [[ -n ${PYTHON:-${RUN_PYTHON:-}} ]]; then
    RUN_PYTHON=${PYTHON:-$RUN_PYTHON}
else
    prepare_run_python tzlocal || exit 1
fi
: "${RUN_PYTHON:=python3}"
export RUN_PYTHON
python3() { command "$RUN_PYTHON" "$@"; }
# The files write beside their sources, and the staged source is read-only: run in a copy.
copy_source --exclude=./.git --exclude=./.venv --exclude=./codex . || exit 1
cd "$fixture/source" || exit 1

# The machine's docker: a recording one, first on PATH and outside pytest's folders. Nothing may call it.
asked=$RUN_EVIDENCE/machine-docker.log
: > "$asked" || exit 1
mkdir -p "$fixture/machine-docker" || exit 1
printf '%s\n' '#!/bin/sh' "printf '%s\\n' \"\$*\" >> '$asked'" 'echo 0.0.0.0' \
    > "$fixture/machine-docker/docker" || exit 1
chmod +x "$fixture/machine-docker/docker" || exit 1
export PATH="$fixture/machine-docker:$PATH"

guards=tests/test_conftest_guards.py
run_pytest 19 \
    tests/test_cluster_certificates.py::test_pairing_leaves_the_node_with_a_certificate \
    tests/test_cluster_certificates.py::test_pairing_never_asks_the_machines_docker \
    tests/test_cluster_certificates.py::test_pairing_with_no_docker_on_path \
    tests/test_cluster_certificates.py::test_node_keeper_uses_the_test_docker_path \
    tests/test_cluster_certificates.py::test_node_docker_is_executable_before_it_is_published \
    tests/test_frontdoor_two_box.py::test_a_rig_that_fails_while_it_is_set_up_leaves_no_process \
    "$guards::test_a_stand_in_docker_of_the_test_is_still_run" \
    "$guards::test_a_docker_below_the_temp_folder_is_the_machines" \
    "$guards::test_a_container_mark_without_its_opt_in_reads_no_real_docker" \
    "$guards::test_overlay_opt_in_without_a_lease_reads_no_real_docker" \
    "$guards::test_overlay_reads_docker_only_during_its_exact_opt_in_and_lease" \
    "$guards::test_the_opted_in_public_door_rig_reads_its_own_docker" \
    "$guards::test_every_mark_that_may_change_docker_may_read_it" \
    "$guards::test_windows_child_docker_resolves_only_on_the_child_path" \
    "$guards::test_a_mutating_docker_exe_command_fails_the_test" \
    "$guards::test_an_empty_path_reads_no_docker_at_all" \
    "$guards::test_a_path_of_the_tests_own_folders_has_no_docker" || exit 1

# The files that asked: whole, and these have no skips on Linux (non-root, with openssl).
python3 -m pytest -q -rfEs -p no:cacheprovider --basetemp="$fixture/whole" \
    tests/test_cluster_certificates.py tests/test_advisor_link_server.py tests/test_front_door_advisor.py \
    2>&1 | tee "$RUN_EVIDENCE/whole.log" || exit 1
! grep -Eq '[0-9]+ skipped' "$RUN_EVIDENCE/whole.log" || exit 1
# Two cases fail on spark boxes without this change too (at 19a110ad3c): they are not this issue's.
python3 -m pytest -q -rfEs -p no:cacheprovider --basetemp="$fixture/rest" \
    "$guards" tests/test_cluster_upgrade.py tests/test_node_leave.py tests/test_cluster_door.py \
    tests/test_accounts_migrate.py \
    --deselect tests/test_cluster_door.py::test_a_changed_address_needs_no_change_at_the_client \
    --deselect tests/test_node_leave.py::test_a_leave_that_stops_halfway_is_repeated \
    2>&1 | tee "$RUN_EVIDENCE/rest.log" || exit 1

if [[ -s $asked ]]; then
    printf 'The machine docker was asked:\n' >&2
    head -n 20 "$asked" >&2
    exit 1
fi
finish_run
