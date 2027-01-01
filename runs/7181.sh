#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=platform-specific kit=none tools=git,tar,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7181 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
fi
mkdir "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" | tar -xf - -C "$fixture/source"
cd "$fixture/source"
# Delay only the real accounts fixture's child process past the old wall-clock budget.
# An isolated checkout keeps the Python startup hook away from every other process.
cat > sitecustomize.py <<'PY'
import sys
import time
from pathlib import Path

args = sys.orig_argv[1:]
if len(args) > 1 and Path(args[0]).name == "release_check_primary.py" and args[1] == "accounts":
    time.sleep(62)
PY
run_pytest 1 --runxfail 'tests/test_release_check_suites.py::test_the_disposable_primary_of_an_admin_case_starts[accounts]'
finish_run
