#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=pwsh,python3.11
# covers: runs/1350.ps1 names one toolchain for the build inside its service test. The script's own function runs under PowerShell with stand-in programs; the Windows service itself is runs/1350.ps1.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6941 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
export POWERSHELL_TELEMETRY_OPTOUT=1 RAGON_REQUIRE_PWSH=1
run_pytest 3 tests/test_run_1350_ps1.py
finish_run
