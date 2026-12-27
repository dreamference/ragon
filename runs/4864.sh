#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# covers: an advisor start whose front or cluster port is taken ends with the port's name and leaves a running advisor alone.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4864 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

# The certificates of the test ask Docker for a search container. This stands in for a Docker without containers.
mkdir "$fixture/bin"
cat > "$fixture/bin/docker" <<'SH'
#!/bin/sh
printf '%s\n' "$*" >> "${0%/*}/docker.log"
case "$1" in ps|images) exit 0 ;; esac
echo "Error: No such object" >&2
exit 1
SH
chmod +x "$fixture/bin/docker"
export PATH="$fixture/bin:$PATH"

cd "$RUN_REPO"
python3 -m pytest -q -rs -p no:cacheprovider \
    'tests/test_service_port_conflicts.py::test_occupied_second_port[advisor-link]' \
    tests/test_service_port_conflicts.py::test_advisor_setup_with_occupied_cluster_link \
    'tests/test_port_claim.py::test_a_second_service_on_the_same_ports_ends_and_the_first_serves_on[advisor-link]' \
    tests/test_port_claim.py::test_a_second_advisor_setup_that_fails_leaves_the_running_one \
    tests/test_port_claim.py::test_a_front_that_serves_goes_on_when_its_new_link_port_is_taken \
    tests/test_port_claim.py::test_an_advisor_setup_sees_a_stranger_beside_its_own_front \
    2>&1 | tee "$RUN_EVIDENCE/advisor.log"
cp "$fixture/bin/docker.log" "$RUN_EVIDENCE/docker.log" 2>/dev/null || true
grep -Eq '^7 passed' "$RUN_EVIDENCE/advisor.log" || exit 1
finish_run
