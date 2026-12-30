#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=git,sqlite3
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
export RUN_ISSUE=${RUN_ISSUE:-5792} RUN_PLATFORM=${RUN_PLATFORM:-linux}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    RUN_EVIDENCE=$(mktemp -d)
    export RUN_EVIDENCE
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 5792 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
fi
run_pytest 2 \
    tests/test_macos_forge.py::test_macos_nightly_forge_set_restores_every_ref \
    tests/test_macos_forge.py::test_the_restore_check_discovers_the_installed_macos_backup_directory
finish_run
