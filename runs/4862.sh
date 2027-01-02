#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# covers: dreamference/ragon-tracker#4862. The real report step of the dry run, against a simulated GitHub:
# the reporter finds its own old issue.
# Starts no workflow and writes nothing on GitHub.
# Needs a Python with pytest and PyYAML (PYTHON, else .venv, else python3), jq and bash.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4862 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

python=${PYTHON:-python3}
[ -n "${PYTHON:-}" ] || [ ! -x "$RUN_REPO/.venv/bin/python" ] || python=$RUN_REPO/.venv/bin/python
command -v jq > /dev/null || { echo 'jq is missing' >&2; exit 1; }
log=$fixture/pytest.log
cd "$RUN_REPO" || exit 1
dry=tests/test_release_dry_run.py
"$python" -m pytest "$dry::test_report_finds_old_open_incident" \
    "$dry::test_report_takes_only_the_exact_title_of_an_issue" \
    "$dry::test_report_writes_nothing_when_the_issues_cannot_be_read_in_full" \
    "$dry::test_the_report_opens_updates_and_closes_one_issue" \
    -q -rs -p no:cacheprovider > "$log" 2>&1 || { cat "$log"; exit 1; }
cat "$log"
# A skipped case is no proof.
if grep -qE '[0-9]+ skipped' "$log"; then exit 1; fi
finish_run
