#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=python3.11
# Tracker #4887: the built package's dev extra asks for no macOS 13+ PDFium wheel on macOS 12.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4887 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The test builds the real wheel with this interpreter.
prepare_run_python setuptools wheel packaging || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 1 tests/test_release_install.py::test_the_dev_extra_does_not_require_macos_13_wheels_on_macos_12
finish_run
