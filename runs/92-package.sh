#!/usr/bin/env bash
# est_minutes=6 needs=none platform=mac scope=platform-specific tools=python3
# RUN_KIT contains the Mac release tarball. Verify its pin and start the programs after extraction.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 92 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $RUN_PLATFORM == mac && $(uname -s) == Darwin && $(uname -m) == arm64 ]]
asset=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["asset"])' "$RUN_REPO/.github/release-engine-macos.json")
archive="${RUN_KIT:?}/$asset"
python3 "$RUN_REPO/scripts/mac_engine_stage.py" check "$archive"
python3 "$RUN_REPO/scripts/mac_engine_tarball.py" verify "$archive"
finish_run
