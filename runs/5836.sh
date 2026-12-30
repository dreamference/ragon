#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
set -eu
source "$(dirname "$0")/common.bash"
start_run 5836 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"$RUN_PYTHON" -c 'import av'
"$RUN_PYTHON" -m pytest -q \
    tests/test_speech_native.py::test_damaged_recording_reports_undecodable_audio \
    tests/test_speech_native.py::test_a_failing_model_answers_503_with_the_reason_and_the_server_lives
finish_run
