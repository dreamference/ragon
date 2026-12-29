#!/usr/bin/env bash
# est_minutes=40 needs=none platform=linux scope=shared kit=none
# Tracker #515: the public page's revocation journal (PW-30), `web public unlock` (PW-53) and the
# access log (PW-47), by their own tests: also that a revoke the primary missed when the air gap closed
# the page is tried again by the same server, and that old days of the log go without a visitor. Source only: RUN_REPO needs its `codex` submodule, and the
# box needs python3 with pytest and dreamference's dependencies, and cargo.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 515 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
export PYTHONDONTWRITEBYTECODE=1
python3 -m pytest -q -p no:cacheprovider tests/test_remote_public_web_cli.py tests/test_admin_reference.py \
    2>&1 | tee "$RUN_EVIDENCE/python.log"

# The web crate builds only inside the patched Codex workspace.
PYTHONPATH="$RUN_REPO" python3 - "$fixture/export" <<'PY'
import sys
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder
if not CodexBrandedBuilder.prepare_source(sys.argv[1]):
    sys.exit("The Codex export failed")
PY
cd "$fixture/export/codex-rs"
cargo test --release -p ragon-web-server --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    --test public_signin --test public_signin_ws --test public_wiring 2>&1 | tee "$RUN_EVIDENCE/cargo.log"
finish_run
