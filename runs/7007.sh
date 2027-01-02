#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark scope=shared kit=none tools=python3.11,ssh-keygen,pwsh
# covers: Windows model sync records and Linux cache files against the disk preflight.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7007 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python
run_pytest 10 \
    tests/test_release_install.py::test_node_update_budgets_only_for_missing_default_model_downloads \
    tests/test_fit_embed.py::test_windows_update_budgets_only_for_missing_default_model_downloads \
    tests/test_install_node_ps1.py::test_the_installer_fit_proof_works_without_a_userprofile
finish_run
