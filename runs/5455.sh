#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11,pwsh
# Tracker #5455: install.ps1 reads, copies and moves its files under a TEMP with square brackets.
# The checksum reader runs under PowerShell; the other calls are checked in the script's text.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5455 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
file=tests/test_install_ps1.py
run_pytest 2 "$file::test_reads_release_checksums_under_a_literal_bracketed_temp_path" \
    "$file::test_no_file_under_temp_is_taken_as_a_wildcard"
finish_run
