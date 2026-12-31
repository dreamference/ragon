#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: A restore into a linked session folder is refused, naming the link, before anything is written.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6391 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 1 \
    tests/test_primary_backup.py::test_linked_session_destination_is_reported_before_any_section_is_written
finish_run
