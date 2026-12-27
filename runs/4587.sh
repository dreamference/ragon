#!/bin/sh
# Tracker #4587 (#3853, #3968): on Windows the built-ragon fixtures and the release step's shell
# cases skip with a reason instead of failing at setup. Run from a committed checkout or its export,
# with a Python that has the test dependencies (PYTHON). Windows is stood in for by the tests; no
# model, GPU, built ragon or Windows box.
# est_minutes=2
set -u
cd "$(dirname "$0")/.." || exit 2
python=${PYTHON:-python3}
head=$(git rev-parse HEAD 2>/dev/null || cat .ragon-commit 2>/dev/null || echo unknown)
result=PASS
"$python" -m pytest -q -rs tests/test_release_build_built_ragon_gate.py tests/test_home_settings.py \
    tests/test_ragon_compat_offline.py || result=FAIL
echo "RUN-RESULT issue=4587 result=$result platform=$(uname -s)-$(uname -m) head=$head needs=none"
[ "$result" = PASS ]
