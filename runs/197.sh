#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
# covers: the built watchdog against killed, hung, off, foreign and short-lived services and a full disk, on Linux, macOS and Windows.
# Each proof needs a computer of its own: a container with systemd, a disposable Mac, a disposable Windows. No test box
# is one. The hosted steps have them and run the built program there; this script reads what those steps reported.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 197 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

# The last repair of this issue (#2069 #2068 #2072 #2073 #2248).
fix=455c195eae9ca4575a6ed0591f82a042ae181674
evidence=$RUN_EVIDENCE
passed=

# hosted PLATFORM WORKFLOW JOB|STEP...: notes a pass, ends with FAIL on a proof that failed, goes on without a verdict.
hosted() {
    local platform=$1 workflow=$2 rc=0
    shift 2
    (
        # check_ci keeps its git folder in the fixture and removes the fixture when it has no verdict.
        fixture=$(mktemp -d "$fixture/hosted.XXXXXX") || exit 1
        RUN_EVIDENCE="$evidence/$platform-${workflow%.yml}"
        mkdir -p "$RUN_EVIDENCE" || exit 1
        if [[ $workflow == release-dry-run.yml ]]; then
            check_release_build_ci "$fix" "$@"
        else
            check_ci "$workflow" "$fix" "$@"
        fi
    ) || rc=$?
    printf '%s, %s: %s\n' "$platform" "$workflow" "$rc"
    case $rc in
        0) passed+=" $platform " ;;
        75) ;;
        *) exit 1 ;;
    esac
}

linux="Test the primary's watchdog against real services"
mac="Test the primary's watchdog against launchd"
windows="The primary's watchdog against the service manager"
# The release dry run builds all three. The Mac and Windows workflows also run alone, and a pass there counts as well.
# Only the Intel Mac is named: the Apple silicon build may run on a Mac that is kept, where the step is left out.
hosted linux release-dry-run.yml "build / ragon|$linux"
hosted mac build-clients.yml "x86_64-apple-darwin|$mac"
hosted mac release-dry-run.yml "build / ragon-clients / x86_64-apple-darwin|$mac"
hosted windows windows.yml \
    "Install and air gap - x86_64-pc-windows-msvc|$windows" "Install and air gap - aarch64-pc-windows-msvc|$windows"
hosted windows release-dry-run.yml \
    "build / windows / Install and air gap - x86_64-pc-windows-msvc|$windows" \
    "build / windows / Install and air gap - aarch64-pc-windows-msvc|$windows"

missing=
for platform in linux mac windows; do
    [[ $passed == *" $platform "* ]] || missing+=" $platform"
done
if [[ -n $missing ]]; then
    rm -rf -- "$fixture"
    trap - EXIT
    printf 'Hosted evidence pending: no passed watchdog proof yet on:%s\n' "$missing"
    exit 75
fi
finish_run
