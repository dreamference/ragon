#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=git,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7096 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_readme_perf_table.py::test_dgx_spark_conversations_match_the_default_launch \
    tests/test_site_readme.py::test_the_readme_matches_the_built_english_front_page
finish_run
