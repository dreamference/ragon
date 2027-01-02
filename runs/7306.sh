#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 7306 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source --exclude=./codex .
cd "$fixture/source"
prepare_run_python
run_pytest 2 tests/test_release_dry_run.py::test_packaged_admin_fixture_runs_with_only_the_packages_its_step_installs \
    tests/test_release_dry_run.py::test_desktop_accounts_step_installs_only_what_the_real_accounts_gate_needs
finish_run
