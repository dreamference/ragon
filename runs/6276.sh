#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
set -euo pipefail

export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-6276}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-${TMPDIR:-/tmp}}
source "$RUN_REPO/runs/common.bash"
start_run 6276 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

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
name=act_tools::tests::an_interrupt_during_fill_leaves_later_fields_alone
log="$RUN_EVIDENCE/6276-cargo.log"
cargo test -p ragon-browser -j "${RAGON_RUN_JOBS:-4}" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    --lib "$name" -- --exact 2>&1 | tee "$log"
expect_cargo_pass "$log" "$name"
finish_run
