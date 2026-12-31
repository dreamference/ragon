#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared tools=python
set -eu
cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
result=FAIL
trap 'printf "RUN-RESULT issue=6496 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"; [ "$result" = PASS ] || exit 1' EXIT
"${RAGON_TEST_PYTHON:-${RUN_PYTHON:-python3}}" - <<'PY'
import pytest
from dreamference.admin.runner import AdminRunner

AdminRunner.platform_name = classmethod(lambda cls: "darwin")
raise SystemExit(pytest.main([
    "-q", "-p", "no:cacheprovider",
    "tests/test_admin_picks.py::test_a_list_that_cannot_be_read_refuses_the_pick",
    "tests/test_admin_picks.py::test_a_picked_folder_that_is_gone_is_an_error",
]))
PY
result=PASS
