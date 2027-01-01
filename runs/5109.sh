#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: a front door turn beside a held request, also when one node misses its first check.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5109 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python 'tzlocal>=5.0' || exit 1
# These nodes have no containers; the programs they start ask this docker, also where there is none.
mkdir -p "$RUN_EVIDENCE/bin"
printf '#!/bin/sh\nexit 1\n' > "$RUN_EVIDENCE/bin/docker"
chmod +x "$RUN_EVIDENCE/bin/docker"
export PATH="$RUN_EVIDENCE/bin:$PATH"
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_front_door_gate.py::test_the_gate_of_a_primary_uses_its_nodes \
    tests/test_front_door_gate.py::test_the_gate_of_a_primary_uses_a_node_that_answers_late
finish_run
