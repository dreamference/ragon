#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6886 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" \
    tests/test_release_workflow_files.py \
    .github/workflows/google-service-container.yml \
    .github/workflows/searxng-docker.yml |
    tar -xf - -C "$fixture/source"
prepare_run_python
cd "$fixture/source"
run_pytest 3 --noconftest \
    tests/test_release_workflow_files.py::test_container_checks_cover_every_release_branch
finish_run
