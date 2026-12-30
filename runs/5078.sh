#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac,linux,spark scope=shared kit=none hosted=true
# Reads the public result of the step "Sandbox setup on a PC with two users" on GitHub's Windows machines; it starts nothing.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 5078 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
step="Sandbox setup on a PC with two users"
check_ci release-dry-run.yml 96e1d30cc9faa4c3e8097bfaa9c0c45c38ba6534 \
    "build / windows / Install and air gap - aarch64-pc-windows-msvc|$step" \
    "build / windows / Install and air gap - x86_64-pc-windows-msvc|$step" \
    --also-workflow "windows.yml|Install and air gap - aarch64-pc-windows-msvc|$step" \
    --also-workflow "windows.yml|Install and air gap - x86_64-pc-windows-msvc|$step" \
    --source '.github/workflows/windows.yml#checks#Sandbox setup on a PC with two users|$rights.Replace("D:PAI(", "D:P(")' || exit 1
finish_run
