#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
# Hosted Ubuntu arm64 AppArmor setup and index router test.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 5015 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

for tool in python3 curl git; do
    if ! command -v "$tool" >/dev/null; then
        rm -rf -- "$fixture" || exit 1
        trap - EXIT
        printf 'Hosted evidence pending: %s is unavailable\n' "$tool"
        exit 75
    fi
done

# Both steps can fail for reasons outside the AppArmor and router check.
check_ci release-dry-run.yml 5ef475399b380b706a9de8c83c0ea1d0ab08ea99 \
    'build / ragon@ubuntu-24.04-arm|~Install the code indexers and their sandbox|~Test the code index router' \
    --source '.github/workflows/release-dry-run.yml#build|uses: ./.github/workflows/release-build.yml' \
    '.github/workflows/release-build.yml#ragon#Install the code indexers and their sandbox|sudo apparmor_parser -r /etc/apparmor.d/ragon-bwrap' \
    '.github/workflows/release-build.yml#ragon#Install the code indexers and their sandbox|sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=1' \
    '.github/workflows/release-build.yml#ragon#Test the code index router|export RAGON_REQUIRE_INDEXERS=1' || exit 1
finish_run
