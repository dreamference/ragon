#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=${RUN_ISSUE:-5931}
export RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 5931 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
run_pytest 2 \
    tests/test_install_node_upgrade_e2e.py::test_a_wheel_that_fails_its_checksum_leaves_the_installed_release_alone \
    tests/test_install_node_upgrade_e2e.py::test_a_wheel_that_pip_rejects_leaves_the_old_version_stamp
finish_run
