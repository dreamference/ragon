#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific kit=none
# Run the Mac installer with a disposable HOME and stand-ins for sudo and the service.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
case $(uname -s) in
    Darwin) export RUN_PLATFORM=${RUN_PLATFORM:-mac} ;;
    *) export RUN_PLATFORM=${RUN_PLATFORM:-linux} ;;
esac
export RUN_ISSUE=${RUN_ISSUE:-5254}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
own_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    own_evidence=$(mktemp -d)
    export RUN_EVIDENCE=$own_evidence
fi
cleanup_run() {
    if [[ -n $own_evidence ]]; then
        rm -rf -- "$own_evidence"
    fi
}
source "$root/runs/common.bash"
start_run 5254 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
else
    select_run_python
fi
run_pytest 4     tests/test_install_mac_node.py::test_root_service_install_uses_root_home     tests/test_install_mac_node.py::test_mac_node_update_command_uses_root_home     tests/test_install_mac_node.py::test_an_old_root_owned_ragon_home_gets_a_scoped_repair_command
finish_run
