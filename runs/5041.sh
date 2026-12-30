#!/usr/bin/env bash
# est_minutes=25 needs=clean-install platform=mac scope=platform-specific
# RUN_PREVIOUS_KIT, RUN_PREVIOUS_HEAD and RUN_RELEASE_SIGNER identify the prior
# release and the expected Apple team. RUN_HOSTED_RUN and RUN_HOSTED_JOBS are
# the Actions run and jobs JSON for this attempt, exported by the placement program.
# RUN_RELEASE_REPO (optional) names a release channel that offers the candidate.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}"
# shellcheck source=runs/common.bash
source "$RUN_REPO/runs/common.bash"
if ! select_run_python >/dev/null 2>&1; then
    printf 'BLOCKED issue=5041 needs=Python 3.11\n'
    exit 75
fi
start_run 5041 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=clean-install'
rc=0
"$RUN_PYTHON" "$RUN_REPO/runs/5041.py" || rc=$?
if [[ $rc == 75 ]]; then
    rm -rf -- "$fixture"
    trap - EXIT
    exit 75
fi
[[ $rc == 0 ]]
finish_run
