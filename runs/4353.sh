#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac,linux,spark scope=shared kit=none hosted=true
# Reads the public result of the step "The primary's watchdog against the service manager" on GitHub's Windows machines; it starts nothing.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 4353 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
step="The primary's watchdog against the service manager"
check_ci release-dry-run.yml 96e1d30cc9faa4c3e8097bfaa9c0c45c38ba6534 \
    "build / windows / Install and air gap - aarch64-pc-windows-msvc|$step" \
    "build / windows / Install and air gap - x86_64-pc-windows-msvc|$step" \
    --also-workflow "windows.yml|Install and air gap - aarch64-pc-windows-msvc|$step" \
    --also-workflow "windows.yml|Install and air gap - x86_64-pc-windows-msvc|$step" \
    --source '.github/workflows/windows.yml#checks#The primary'"'"'s watchdog against the service manager|-File scripts\ci\primary_watchdog_windows.ps1 $watchdog' \
    --source 'scripts/ci/primary_watchdog_windows.ps1|the watchdog'"'"'s program stays for the next try' || exit 1
finish_run
