#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# covers: dreamference/ragon-tracker#4861. The real release-on-green decision: only the literal true switches it on.
# Starts no workflow and writes nothing on GitHub.
# Needs a Python with pytest and PyYAML (PYTHON, else .venv, else python3) and bash.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4861 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

python=${PYTHON:-python3}
[ -n "${PYTHON:-}" ] || [ ! -x "$RUN_REPO/.venv/bin/python" ] || python=$RUN_REPO/.venv/bin/python
log=$fixture/pytest.log
cd "$RUN_REPO" || exit 1
t=tests/test_release_on_green.py
"$python" -m pytest "$t::test_only_true_switches_it_on" \
    -q -rs -p no:cacheprovider > "$log" 2>&1 || { cat "$log"; exit 1; }
cat "$log"
# A skipped case is no proof.
if grep -qE '[0-9]+ skipped' "$log"; then exit 1; fi
finish_run
