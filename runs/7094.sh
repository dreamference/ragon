#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=${RUN_ISSUE:-7094} RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 7094 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
prepare_run_python tzlocal Pillow
run_pytest 10 tests/test_port_claim.py::test_advisor_binds_without_reverse_dns_before_its_companion \
    tests/test_port_claim.py::test_accounts_bind_without_reverse_dns \
    tests/test_port_claim.py::test_audit_preview_binds_without_reverse_dns \
    tests/test_port_claim.py::test_diffusion_binds_without_reverse_dns \
    tests/test_diffusion_server.py::test_the_serving_script_starts_without_the_package \
    tests/test_port_claim.py::test_siglip_binds_without_reverse_dns \
    'tests/test_port_claim.py::test_a_second_service_on_the_same_ports_ends_and_the_first_serves_on[advisor-link]' \
    'tests/test_service_port_conflicts.py::test_occupied_second_port[siglip-images]'
finish_run
