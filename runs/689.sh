#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac,linux,spark scope=shared kit=none hosted=true
# covers: #689. In a manual Windows engine proof or release dry run, the job packs the pinned engine and the
# packaged server answers a question under the release runner's service account, the account that
# refused the 0.9.11 engine. Reads that job's public result; an administrator's own start does not count.
# The release candidate is not read: its windows_x64_runner: github skips this job.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 689 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
serves='.github/workflows/windows.yml#engine#The zip serves a completion'
# The named commit is where the gate came in: a run of it or of a later one counts. --source has the engine pinned now.
check_ci release-dry-run.yml 2a1d0517942d2bcf5564bfbce7bc1c89efe32715 \
    'build / windows / Node engine - windows-gfx1151@self-hosted|Package the signed-off engine|The zip serves a completion' \
    --also-workflow 'windows.yml|Node engine - windows-gfx1151@self-hosted|Package the signed-off engine|The zip serves a completion' \
    --source '.github/release-engine-windows.json|"engine_commit": "236c0e54ae417720cdeb8b427aadd07c364a9e79"' \
    "$serves|python scripts/ci/windows_engine_zip_check.py" \
    "$serves|exit \$LASTEXITCODE" || exit 1
finish_run
