#!/usr/bin/env bash
# est_minutes=5 needs=two-nodes,gpu,model platform=spark scope=platform-specific tools=python3.11
# covers: FrontDoor R61–R63, exact release-candidate functional and counted evidence.
# The planner runs the measured series and supplies its bound artifacts with the candidate kit.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 1086 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=two-nodes,gpu,model' || exit 1
[[ $RUN_PLATFORM == spark ]] || exit 1
require_kit || exit 1
launcher=$(linux_launcher) || exit 1
"$RUN_PYTHON" -I "$RUN_REPO/runs/1086.py" "$RUN_REPO" "$RUN_HEAD" "$RUN_KIT" "$launcher" \
    "$RUN_EVIDENCE" || exit 1
finish_run
