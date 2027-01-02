#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,spark scope=shared kit=none
# The suspension time query binds by name, with no DeprecationWarning (issue 4475).
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4475 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO" || exit 1
export PYTHONDONTWRITEBYTECODE=1
if [[ -n ${PYTHON:-${RUN_PYTHON:-}} ]]; then
    RUN_PYTHON=${PYTHON:-$RUN_PYTHON}
else
    prepare_run_python || exit 1
fi
: "${RUN_PYTHON:=python3}"
export RUN_PYTHON
python3() { command "$RUN_PYTHON" "$@"; }
# The warning exists from Python 3.12 on.
python3 -c 'import sys; sys.exit(sys.version_info < (3, 12))' || exit 1

recheck=tests/test_accounts_enterprise_recheck.py
export PYTHONWARNINGS=error::DeprecationWarning
run_pytest 1 -W error::DeprecationWarning "$recheck::test_the_suspension_time_query_binds_by_name" || exit 1
unset PYTHONWARNINGS
python3 -m pytest -q -p no:cacheprovider --basetemp="$fixture/whole" "$recheck" \
    2>&1 | tee "$RUN_EVIDENCE/whole.log" || exit 1
finish_run
