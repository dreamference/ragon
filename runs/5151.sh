#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=platform-specific kit=none tools=git,python3.11,cargo
set -euo pipefail

export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-5151}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-${TMPDIR:-/tmp}}
source "$RUN_REPO/runs/common.bash"
start_run 5151 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
if git -C codex rev-parse --show-prefix 2>/dev/null | grep -qx ''; then
    "${RUN_PYTHON:-python3}" - "$fixture/src" <<'PY'
import sys
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

sys.exit(not CodexBrandedBuilder.prepare_source(sys.argv[1]))
PY
else
    export_codex
fi

cd "$fixture/src/codex-rs"
name=a_snap_launcher_is_not_a_smoke_test_browser
log="$RUN_EVIDENCE/5151-cargo.log"
cargo test --release -p ragon-browser -j "${RAGON_RUN_JOBS:-4}" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    --test real_chromium_smoke "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
