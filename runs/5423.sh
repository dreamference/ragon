#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# The verdict pairs one attempt with one and holds a significant loss before any other verdict.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5423 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python
mkdir -p "$fixture/source"
git -C "$RUN_REPO" archive "$RUN_HEAD" | tar -xf - -C "$fixture/source"
"$RUN_PYTHON" -m venv "$fixture/venv"
export PATH="$fixture/venv/bin:$PATH"
cd "$fixture/source"
python -m pip install -q -e ".[dev]" 2>&1 | tee "$RUN_EVIDENCE/install.log"
python -m pytest tests/test_swe_bench_verdict_one_attempt.py tests/test_swe_bench_verdict.py -q -rA \
    2>&1 | tee "$RUN_EVIDENCE/verdict.log"
finish_run
