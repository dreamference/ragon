#!/usr/bin/env bash
# est_minutes=3 needs=none
cd "$(dirname "$0")/.." || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
head=$(git rev-parse HEAD) || exit 1
result=FAIL
case "$platform" in
    darwin) targets=(tests/test_native_suite_tools.py) ;;
    linux) targets=(
        tests/test_advisor_quality_spark.py::test_one_hold_gives_every_answer_and_the_night_reads_them
        tests/test_release_build_code_index_gate.py::test_the_install_step_stops_without_a_jdk
        tests/test_desktop_qa_release_tag.py::test_the_lan_leg_confirms_the_primary_by_name_and_retries_a_missed_browse
        tests/test_port_claim.py::test_a_front_that_serves_goes_on_when_its_new_link_port_is_taken
    ) ;;
    *) targets=() ;;
esac
if (("${#targets[@]}" > 0)) && node --version &&
    "${PYTHON:-.venv/bin/python}" -m pytest -q "${targets[@]}" \
        tests/test_web_ask_browser_gated.py::test_the_chat_driver_does_not_forward_the_login_commands_stderr; then
    result=PASS
fi
printf 'RUN-RESULT issue=5680 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
test "$result" = PASS
