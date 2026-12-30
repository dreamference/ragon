#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark scope=shared tools=python3.11,git
# The release build's step "Run a real cloud task with the built ragon", on the kit's ragon.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6467 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Linux ]] || exit 1

require_kit
ragon=$(linux_launcher)
workflow="$RUN_REPO/.github/workflows/release-build.yml"
base=$(sed -n 's/^ *--base \(docker[^ ]*@sha256:[0-9a-f]*\)$/\1/p' "$workflow")
[[ -n $base ]] || { printf '%s\n' 'The step pins no base image' >&2; exit 1; }

copy_source dreamference tests setup.py README.md .github
cd "$fixture/source"
prepare_run_python
export PYTHONPATH="$PWD" RAGON_BIN="$ragon" RAGON_REQUIRE_CLOUD_TASK=1
# The box may have a task image of its own node: it gets that one back.
image=localhost/ragon-task-base
runtime=$("$RUN_PYTHON" -c 'from dreamference.remote.cloud_task_worker import find_runtime; print(find_runtime()[0] or "")')
if [[ -z $runtime ]]; then
    # A box without one shows nothing about the fix: no receipt, another box is asked.
    trap - EXIT
    rm -rf -- "$fixture"
    printf '%s\n' 'TOOLS-MISSING podman or docker'
    exit 75
fi
before=$("$runtime" image inspect --format '{{.Id}}' "$image" 2>/dev/null) || before=
cleanup_run() {
    local built
    built=$("$runtime" image inspect --format '{{.Id}}' "$image" 2>/dev/null) || return 0
    [[ $built != "$before" ]] || return 0
    if [[ -n $before ]]; then
        "$runtime" tag "$before" "$image" && "$runtime" rmi "$built" >/dev/null
    else
        "$runtime" rmi "$image" >/dev/null
    fi
}
"$RUN_PYTHON" - "$ragon" "$base" <<'PY' 2>&1 | tee "$RUN_EVIDENCE/image.log"
import sys
from pathlib import Path

from dreamference.remote.cloud_task_image import build

sys.exit(build(Path(sys.argv[1]), sys.argv[2]))
PY
run_pytest 10 tests/test_cloud_task_real.py
finish_run
