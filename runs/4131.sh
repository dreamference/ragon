#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
# covers: Hosted arm64 release dry run that sets up the indexers under the AppArmor restriction and passes the router step.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 4131 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# Both steps also download tools or run a whole crate's tests, so a red one is no verdict on this issue.
check_ci release-dry-run.yml 5ef475399b380b706a9de8c83c0ea1d0ab08ea99 \
    'build / ragon|~Install the code indexers and their sandbox|~Test the code index router' \
    --source '.github/workflows/release-build.yml#ragon#Install the code indexers and their sandbox|sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=1' \
    '.github/workflows/release-build.yml#ragon#Install the code indexers and their sandbox|sudo apparmor_parser -r /etc/apparmor.d/ragon-bwrap' \
    '.github/workflows/release-build.yml#ragon#Test the code index router|export RAGON_REQUIRE_INDEXERS=1' || exit 1
finish_run
