#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac,linux,spark scope=shared kit=none hosted=true
# covers: #6501 #5029 #5030 #4710. On GitHub's own Windows machines of both processors: the sandbox files of
# two accounts, the launcher's tests, the update from the published release and the Desk undo tests are green.
# Reads those jobs' public results; it starts nothing.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 6501 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
steps='Sandbox files of two accounts|Launcher tests|Update from the published release to this build|Desk sandbox against the built ragon'
update='.github/workflows/windows.yml#ragon#Update from the published release to this build'
# The named commit is the one before the repair; --source counts only runs that have it.
check_ci release-dry-run.yml d7cc934442bf0a57ea402026b6f7e4257e6fa5bf \
    "build / windows / ragon - aarch64-pc-windows-msvc|$steps" \
    "build / windows / ragon - x86_64-pc-windows-msvc|$steps" \
    --also-workflow "windows.yml|ragon - aarch64-pc-windows-msvc|$steps" \
    --also-workflow "windows.yml|ragon - x86_64-pc-windows-msvc|$steps" \
    --source "$update|was offered nothing newer than" \
    '.github/workflows/windows.yml#ragon#Launcher tests|cargo test --release -p ragon-launcher' \
    '.github/workflows/windows.yml#ragon#Desk sandbox against the built ragon|--lib -- undo snapshot' || exit 1
finish_run
