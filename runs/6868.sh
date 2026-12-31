#!/usr/bin/env bash
# Tracker #6868: the release gate refuses a missing, red, old or partial messenger result, and the bridges' e2e
# tests fail in a release-gate run that skips them. Made-up receipts of the real runner; no account or network.
# est_minutes=12 needs=none platform=linux,spark scope=shared kit=none tools=python3,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6868 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
gate=tests/test_release_build_telegram_gate.py
run_pytest 18 \
    $gate::test_a_fresh_green_run_of_the_packaged_commit_is_accepted \
    $gate::test_a_red_or_partial_run_is_refused \
    $gate::test_a_run_of_another_commit_or_release_is_refused \
    $gate::test_a_result_older_than_a_day_and_a_margin_is_refused \
    $gate::test_no_result_is_a_refusal \
    $gate::test_the_receipt_holds_verdicts_and_no_text

# The bridge crates as a workspace of their own, from the job's own step in messengers-e2e.yml.
cp -R ragon-rs contracts "$fixture/"
"$RUN_PYTHON" - "$fixture/ragon-rs/Cargo.toml" <<'PY'
import sys
from pathlib import Path
import textwrap

flow = Path(".github/workflows/messengers-e2e.yml").read_text(encoding="utf-8")
body = flow.split("<<'TOML'\n")[1].rsplit("TOML\n", 1)[0]
Path(sys.argv[1]).write_text(textwrap.dedent(body.rstrip(" ")), encoding="utf-8")
PY
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"}
name=a_release_gate_run_fails_instead_of_skipping
(cd "$fixture/ragon-rs" && cargo test -p ragon-chat --test real_web "$name" -- --exact) 2>&1 |
    tee "$RUN_EVIDENCE/real-web.log"
expect_cargo_pass "$RUN_EVIDENCE/real-web.log" "$name"
finish_run
