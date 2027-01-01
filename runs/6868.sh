#!/usr/bin/env bash
# Tracker #6868: the release workflow refuses a missing, red, old or partial messenger result, the latest result
# counts, and the bridges' e2e job needs every test of every target. The steps' own scripts run over
# made-up receipts of the real runner; no account or network.
# est_minutes=12 needs=none platform=linux,spark scope=shared kit=none tools=python3,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6868 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 34 tests/test_release_build_telegram_gate.py
run_pytest 1 tests/test_workflow_concurrency.py::test_no_push_replaces_a_waiting_messengers_run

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
