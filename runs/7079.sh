#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7079 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source .github/workflows docs/apps/desktop/install.md tests/test_macos_ci_runner.py || exit 1
cd "$fixture/source" || exit 1
"${RUN_PYTHON:?}" -m pytest --noconftest -q \
    tests/test_macos_ci_runner.py::test_intel_mac_desktop_install_guide_names_feature_limits \
    tests/test_macos_ci_runner.py::test_only_the_apple_silicon_client_is_routed_to_the_mac \
    > "$RUN_EVIDENCE/tests.log" 2>&1 || exit 1
finish_run
