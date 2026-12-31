#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail

export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_ISSUE=${RUN_ISSUE:-6789}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
export RUN_EVIDENCE=${RUN_EVIDENCE:-${TMPDIR:-/tmp}}
source "$RUN_REPO/runs/common.bash"
start_run 6789 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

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

name=downloads::tests::a_new_download_sweeps_the_partial_files_an_ended_process_left
cd "$fixture/src/codex-rs"
cargo test -p ragon-browser -j "${RAGON_RUN_JOBS:-4}" \
    --target-dir "${CARGO_TARGET_DIR:-$fixture/target}" \
    --lib "$name" -- --exact | tee "$fixture/test.log"
expect_cargo_pass "$fixture/test.log" "$name"
finish_run
