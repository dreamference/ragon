#!/usr/bin/env bash
# est_minutes=1
# needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
status=1
test_name=tests::model_timeout_names_supported_status_command
if [[ -n "${RAGON_LAUNCHER_TEST_BIN:-}" && -x "$RAGON_LAUNCHER_TEST_BIN" ]] &&
    "$RAGON_LAUNCHER_TEST_BIN" --list --exact "$test_name" | grep -Fx "$test_name: test" &&
    "$RAGON_LAUNCHER_TEST_BIN" --exact "$test_name" &&
    { [[ "$platform" != linux ]] || "${PYTHON:-.venv/bin/python}" -c '
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
parser = DreamferenceCLIController.build_parser()
assert parser.parse_args(["status"]).command == "status"
'; }; then
    result=PASS
    status=0
fi
printf 'RUN-RESULT issue=5632 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$status"
