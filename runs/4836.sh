#!/usr/bin/env bash
# est_minutes=2
# Two night runs that end on the same date each keep their own morning report. The tests make their
# own queue, repository and stand-in `ragon` in a temporary folder.
# Shared code: one platform is enough. Set LAUNCHER_DIR to a prepared Codex export's `codex-rs` to
# run the launcher's half (`ragon night run`) too.
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
python=python3
[[ -x .venv/bin/python ]] && python=.venv/bin/python
result=PASS
"$python" -m pytest -q \
    tests/test_night_shift.py::test_overlapping_runs_preserve_both_morning_reports \
    tests/test_night_shift.py::test_many_reports_written_at_once_are_all_kept || result=FAIL
if [[ -n ${LAUNCHER_DIR:-} ]]; then
    out=$(cd "$LAUNCHER_DIR" && cargo test --release -p ragon-launcher reports_written_at_once_are_all_kept 2>&1) || result=FAIL
    printf '%s\n' "$out" | tail -n 20
    [[ $out == *"reports_written_at_once_are_all_kept ... ok"* ]] || result=FAIL
fi
printf 'RUN-RESULT issue=4836 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
[[ $result == PASS ]]
