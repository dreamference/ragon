#!/usr/bin/env bash
# est_minutes=6
# Replay the advisor proof-kit regressions with pytest's local stage and transport fixtures.
set -eu
cd "$(dirname "$0")/.."
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
head=$(git rev-parse HEAD)
result=FAIL
trap 'printf "RUN-RESULT issue=4522 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"' EXIT
if [[ $platform != linux ]]; then
    echo "The proof kit's SSH stand-ins require a Linux driver." >&2
    exit 1
fi

python=python3
if [[ -x .venv/bin/python ]]; then python=.venv/bin/python; fi
if "$python" -m pytest -q \
    tests/test_advisor_chain.py::test_mac_setup_accepts_only_the_release_manifest \
    tests/test_advisor_stage_answers.py::test_what_would_waste_the_night_is_refused_first \
    tests/test_advisor_quality_controls.py \
    tests/test_advisor_quality_recovery.py::test_second_file_must_repeat_original \
    tests/test_advisor_quality_recovery.py::test_add_preserves_rejection \
    tests/test_advisor_quality_recovery.py::test_wrong_counter_header \
    tests/test_advisor_quality_recovery.py::test_damage_to_ledger_structure \
    tests/test_advisor_quality_recovery.py::test_new_failed_pack_invalidates_old \
    tests/test_advisor_quality_recovery.py::test_pack_repair_in_the_documented_folder \
    tests/test_advisor_quality_recovery.py::test_stop_before_last_token \
    tests/test_advisor_quality_recovery.py::test_digest_values_must_exist \
    tests/test_advisor_quality_recovery.py::test_add_recovers_after_interrupted_manifest_write \
    tests/test_rv4_probe.py::test_a_reading_refused_by_a_busy_lane_does_not_bar_the_verdict
then
    result=PASS
else
    exit 1
fi
