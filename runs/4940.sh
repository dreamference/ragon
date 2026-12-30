#!/usr/bin/env bash
# est_minutes=35 needs=clean-install platform=spark,mac scope=platform-specific
# Spark: a fresh ARM64 guest with an installed node account on its own loop
# volume, all five native units installed (enabled but stopped), and no watchdog
# install. RUN_NODE_HOME is that account's home. RUN_DISPOSABLE_SPARK=1 attests
# that the guest belongs to this run. Mac reports the installed-unit gap.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}"
# shellcheck source=runs/common.bash
source "$RUN_REPO/runs/common.bash"
blocked() {
    printf 'BLOCKED issue=4940 needs=%s\n' "$1"
    exit 75
}
if [[ ${RUN_PLATFORM:-} == mac ]]; then
    blocked 'shipped node with all five watchdog-managed launchd system units'
fi
[[ ${RUN_PLATFORM:-} == spark && $(uname -s) == Linux && $(uname -m) == aarch64 ]] || blocked 'native ARM64 Linux guest'
[[ ${RUN_DISPOSABLE_SPARK:-} == 1 && $EUID == 0 ]] || blocked 'root in a throwaway Spark guest'
[[ -n ${RUN_NODE_HOME:-} && -n ${RUN_KIT:-} ]] || blocked 'installed node home and build kit'
select_run_python || blocked 'Python 3.11'
start_run 4940 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=clean-install'
require_kit
rc=0
"$RUN_PYTHON" "$RUN_REPO/runs/4940.py" "$RUN_KIT" "$RUN_NODE_HOME" "$RUN_EVIDENCE" || rc=$?
if [[ $rc == 75 ]]; then
    rm -rf -- "$fixture"
    trap - EXIT
    exit 75
fi
[[ $rc == 0 ]]
finish_run
