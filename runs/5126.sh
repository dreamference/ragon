#!/usr/bin/env bash
# Run script of #5126 (a front without drafts and 8-bit weights whose other half was set up anew with other
# settings): two stand-in halves on this machine, with no person involved. PYTHON names another interpreter;
# the default is the checkout's .venv.
# est_minutes=2
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
PY=${PYTHON:-.venv/bin/python}
[ -x "$PY" ] || PY=$(command -v python3)
W=tests/test_advisor_8bit_weights.py D=tests/test_advisor_drafts.py
H=tests/test_advisor_stage_hello.py  # the one time limit of the question on the stage link
result=FAIL rc=1
out=$("$PY" -m pytest -q -p no:cacheprovider \
    $W::test_stream_refuses_newly_drafting_peer_without_status \
    $W::test_a_healthy_pair_with_neither_is_not_asked_for_records_before_a_question \
    $W::test_a_front_with_neither_asks_the_link_each_time_and_for_the_record_only_when_it_is_silent \
    $W::test_a_front_of_three_macs_asks_nobody_before_a_question \
    $D::test_without_the_switch_a_half_that_returns_during_the_load_answers \
    $H 2>&1)
code=$?
printf '%s\n' "$out"
# 13 cases; a skipped one (no /proc on this system) proves nothing.
if [ "$code" = 0 ] && grep -Eq '^13 passed in ' <<<"$out"; then
    result=PASS rc=0
fi
echo "RUN-RESULT issue=5126 result=$result platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m) head=$(git rev-parse HEAD) needs=none"
exit "$rc"
