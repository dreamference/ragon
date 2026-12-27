#!/usr/bin/env bash
# est_minutes=1
# Compare admission and capacity for synthetic AMD Linux memory splits.
set -u
cd -- "$(dirname -- "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
result=FAIL
python_bin=${PYTHON:-python3}
if [[ -x .venv/bin/python && -z ${PYTHON:-} ]]; then
    python_bin=.venv/bin/python
fi
if "$python_bin" -m pytest -q tests/test_hardware_strix_halo.py::test_qualified_strix_carve_out_fits_a_default_session; then
    result=PASS
fi
printf 'RUN-RESULT issue=4747 result=%s platform=amd-linux head=%s needs=none\n' "$result" "$head"
[[ $result == PASS ]]
