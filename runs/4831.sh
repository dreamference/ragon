#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared kit=none
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4831 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
python="$RUN_REPO/.venv/bin/python"
if [[ ! -x "$python" ]]; then
    copy_source dreamference tests setup.py pyproject.toml README.md
    cd "$fixture/source"
    python3 -m venv "$fixture/venv"
    python="$fixture/venv/bin/python"
    PIP_NO_INPUT=1 "$python" -m pip --disable-pip-version-check install '.[dev,sdk]' pytest \
        2>&1 | tee "$RUN_EVIDENCE/dependencies.log"
fi

mkdir "$fixture/home"
unset PYTEST_ADDOPTS
HOME="$fixture/home" PYTHONDONTWRITEBYTECODE=1 "$python" -m pytest -q -o addopts= \
    -p no:cacheprovider --basetemp "$fixture/pytest" \
    tests/test_continue_runner.py::test_jsonc_migration_preserves_existing_backup \
    tests/test_continue_runner.py::test_concurrent_jsonc_migrations_keep_both_backups \
    2>&1 | tee "$RUN_EVIDENCE/pytest.log"
grep -Eq '^2 passed in [0-9.]+s$' "$RUN_EVIDENCE/pytest.log"
finish_run
